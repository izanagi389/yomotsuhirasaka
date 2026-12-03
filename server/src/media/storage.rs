//! メディアのファイルの保存先（01-architecture.md「メディア」）。
//!
//! いまはローカルのファイルシステムだけ。S3互換の保存先は、ここに変種を足す（M5 手順 4）。
//! ファイルの名前はどれも [`store`](super::store) が決めたもので、ここでも形を確かめてから使う
//! （保存先の外を指さない。INV-MED-04）。
//!
//! ローカルの並び: `<保存先>/<ワークスペースIDの32桁>/<ランダムな32桁>.<拡張子>`。
//! 書き込みは、同じディレクトリの一時ファイルに書いてから名前を変える（途中までのファイルを配信しない）。

use std::path::{Path, PathBuf};
use std::pin::Pin;

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use uuid::Uuid;

use super::store::valid_file_name;
use crate::config::MediaConfig;

/// メディアのファイルの保存先。
#[derive(Debug, Clone)]
pub enum Storage {
    /// ローカルのファイルシステム。
    Local(Local),
}

/// 読み始めたファイル。
pub struct Opened {
    /// ファイルの大きさ（バイト）。
    pub len: u64,
    pub reader: Pin<Box<dyn AsyncRead + Send>>,
}

impl Storage {
    pub fn from_config(config: &MediaConfig) -> Self {
        Self::Local(Local {
            root: config.root.clone(),
        })
    }

    /// 使えるように用意する。サーバーの起動時に呼ぶ。
    pub fn prepare(&self) -> Result<()> {
        match self {
            Self::Local(l) => l.prepare(),
        }
    }

    /// ファイルを書く。同じ名前のファイルはない前提（名前はランダム）。
    pub async fn put(&self, workspace_id: Uuid, name: &str, bytes: &[u8]) -> Result<()> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => l.put(workspace_id, name, bytes).await,
        }
    }

    /// ファイルを読み始める。なければ None。
    pub async fn open(&self, workspace_id: Uuid, name: &str) -> Result<Option<Opened>> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => l.open(workspace_id, name).await,
        }
    }

    /// ファイルを丸ごと読む。なければ None、`max_bytes` より大きければ None。
    pub async fn read(
        &self,
        workspace_id: Uuid,
        name: &str,
        max_bytes: u64,
    ) -> Result<Option<Vec<u8>>> {
        let Some(opened) = self.open(workspace_id, name).await? else {
            return Ok(None);
        };
        if opened.len > max_bytes {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(usize::try_from(opened.len).unwrap_or(0));
        // 読んでいる間に大きくなっても、上限より先は読まない
        opened
            .reader
            .take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .await
            .context("cannot read media file")?;
        Ok((bytes.len() as u64 <= max_bytes).then_some(bytes))
    }

    /// ファイルを消す（もうなければ何もしない）。
    pub async fn remove(&self, workspace_id: Uuid, name: &str) -> Result<()> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => l.remove(workspace_id, name).await,
        }
    }

    /// 削除したワークスペースのファイルをすべて消す。なければ何もしない。
    pub async fn remove_workspace(&self, workspace_id: Uuid) -> Result<()> {
        match self {
            Self::Local(l) => l.remove_workspace(workspace_id).await,
        }
    }
}

fn ensure_valid(name: &str) -> Result<()> {
    if !valid_file_name(name) {
        anyhow::bail!("unexpected media file name");
    }
    Ok(())
}

/// ローカルのファイルシステムの保存先。
#[derive(Debug, Clone)]
pub struct Local {
    root: PathBuf,
}

impl Local {
    fn workspace_dir(&self, workspace_id: Uuid) -> PathBuf {
        self.root.join(workspace_id.simple().to_string())
    }

    /// 保存先のディレクトリを用意する（なければ作る。他の利用者には読ませない）。
    fn prepare(&self) -> Result<()> {
        let root: &Path = &self.root;
        std::fs::create_dir_all(root)
            .with_context(|| format!("cannot create media directory {}", root.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("cannot set permissions of {}", root.display()))?;
        }
        Ok(())
    }

    async fn put(&self, workspace_id: Uuid, name: &str, bytes: &[u8]) -> Result<()> {
        let dir = self.workspace_dir(workspace_id);
        tokio::fs::create_dir_all(&dir)
            .await
            .with_context(|| format!("cannot create media directory {}", dir.display()))?;
        let tmp = dir.join(format!(".{}.tmp", Uuid::new_v4().simple()));
        let result = async {
            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .await?;
            tokio::io::AsyncWriteExt::write_all(&mut f, bytes).await?;
            f.sync_all().await?;
            drop(f);
            tokio::fs::rename(&tmp, dir.join(name)).await
        }
        .await;
        if let Err(e) = result {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e).context("cannot write media file");
        }
        Ok(())
    }

    async fn open(&self, workspace_id: Uuid, name: &str) -> Result<Option<Opened>> {
        let path = self.workspace_dir(workspace_id).join(name);
        let file = match tokio::fs::File::open(&path).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).context("cannot open media file"),
        };
        let meta = file
            .metadata()
            .await
            .context("cannot read media file metadata")?;
        if !meta.is_file() {
            return Ok(None);
        }
        Ok(Some(Opened {
            len: meta.len(),
            reader: Box::pin(file),
        }))
    }

    async fn remove(&self, workspace_id: Uuid, name: &str) -> Result<()> {
        match tokio::fs::remove_file(self.workspace_dir(workspace_id).join(name)).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("cannot remove media file"),
        }
    }

    /// まず配信の形に合わない名前へ変えて（すぐに配信されなくなる）、それから中身を消す。
    async fn remove_workspace(&self, workspace_id: Uuid) -> Result<()> {
        let dir = self.workspace_dir(workspace_id);
        let trash = self
            .root
            .join(format!(".deleted-{}", Uuid::new_v4().simple()));
        match tokio::fs::rename(&dir, &trash).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("cannot remove media of workspace {workspace_id}"));
            }
        }
        tokio::fs::remove_dir_all(&trash)
            .await
            .with_context(|| format!("cannot remove media of workspace {workspace_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_storage() -> (Storage, PathBuf) {
        let root = std::env::temp_dir().join(format!("yomi-storage-{}", Uuid::new_v4().simple()));
        let storage = Storage::Local(Local { root: root.clone() });
        storage.prepare().unwrap();
        (storage, root)
    }

    fn name() -> String {
        format!("{}.png", Uuid::new_v4().simple())
    }

    #[tokio::test]
    async fn files_are_written_read_and_removed() {
        let (storage, root) = temp_storage();
        let ws = Uuid::new_v4();
        let file = name();
        storage.put(ws, &file, b"abc").await.unwrap();
        assert!(root.join(ws.simple().to_string()).join(&file).is_file());
        let opened = storage.open(ws, &file).await.unwrap().unwrap();
        assert_eq!(opened.len, 3);
        assert_eq!(
            storage.read(ws, &file, 3).await.unwrap().as_deref(),
            Some(&b"abc"[..])
        );
        // 上限より大きければ読まない
        assert_eq!(storage.read(ws, &file, 2).await.unwrap(), None);
        storage.remove(ws, &file).await.unwrap();
        assert!(storage.open(ws, &file).await.unwrap().is_none());
        // もうなくても失敗しない
        storage.remove(ws, &file).await.unwrap();
        storage.remove_workspace(ws).await.unwrap();
        assert!(!root.join(ws.simple().to_string()).exists());
        storage.remove_workspace(ws).await.unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn names_that_could_leave_the_root_are_refused() {
        let (storage, root) = temp_storage();
        let ws = Uuid::new_v4();
        for bad in ["../x.png", "a/b.png", ".hidden.png", "x.svg"] {
            assert!(storage.put(ws, bad, b"x").await.is_err(), "{bad}");
            assert!(storage.open(ws, bad).await.is_err(), "{bad}");
            assert!(storage.remove(ws, bad).await.is_err(), "{bad}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
