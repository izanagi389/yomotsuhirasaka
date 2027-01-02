//! メディアのファイルの保存先（01-architecture.md「メディア」）。
//!
//! ローカルのファイルシステムか、S3互換の保存先（[`s3`](super::s3)。設定の `media.s3`）。
//! ファイルの名前はどれも [`store`](super::store) が決めたもので、ここでも形を確かめてから使う
//! （保存先の外を指さない。INV-MED-04）。
//!
//! ローカルの並び: `<保存先>/<ワークスペースIDの32桁>/<ランダムな32桁>.<拡張子>`。
//! 変換した画像は `<保存先>/<ワークスペースIDの32桁>/variants/<元のファイルの32桁>/<幅>.<拡張子>`（元を消すときにまとめて消す）。
//! 書き込みは、同じディレクトリの一時ファイルに書いてから名前を変える（途中までのファイルを配信しない）。
//! S3互換の保存先も、同じ並びの鍵に置く（S3 は書き終えたものだけが見える）。

use std::path::{Path, PathBuf};
use std::pin::Pin;

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt as _};
use uuid::Uuid;

use super::process::Format;
use super::s3::S3;
use super::store::valid_file_name;
use crate::config::MediaConfig;
use crate::egress::Egress;

/// メディアのファイルの保存先。
#[derive(Debug, Clone)]
pub enum Storage {
    /// ローカルのファイルシステム。
    Local(Local),
    /// S3互換の保存先。
    S3(S3),
}

/// 変換した画像の種類（幅と形式）。幅は設定の一覧で確かめたもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Variant {
    pub width: u32,
    pub format: Format,
}

impl Variant {
    fn file_name(self) -> String {
        format!("{}.{}", self.width, self.format.extension())
    }
}

/// 読み始めたファイル。
pub struct Opened {
    /// ファイルの大きさ（バイト）。
    pub len: u64,
    pub reader: Pin<Box<dyn AsyncRead + Send>>,
}

impl Storage {
    /// 設定から作る（通信はしない）。S3互換の保存先は、外部への送信の共通の仕組み（`egress`）を通す。
    /// それが使えない（`None`）ときに S3互換の保存先を設定していれば、起動できない。
    pub fn from_config(media: &MediaConfig, egress: Option<&Egress>) -> Result<Self> {
        match &media.s3 {
            None => Ok(Self::Local(Local {
                root: media.root.clone(),
            })),
            Some(s3) => {
                let egress = egress
                    .context("media.s3 needs outbound HTTP, which is not available")?
                    .clone();
                Ok(Self::S3(S3::new(s3, egress)?))
            }
        }
    }

    /// 使えるように用意する。サーバーの起動時に呼ぶ。
    pub fn prepare(&self) -> Result<()> {
        match self {
            Self::Local(l) => l.prepare(),
            // 届くかは起動時に確かめない（止まっていても起動し、配信は 503 を返す）
            Self::S3(_) => Ok(()),
        }
    }

    /// ファイルを書く。同じ名前のファイルはない前提（名前はランダム）。
    pub async fn put(&self, workspace_id: Uuid, name: &str, bytes: &[u8]) -> Result<()> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => l.put(workspace_id, name, bytes).await,
            Self::S3(s) => s.put(&object_key(workspace_id, name), bytes).await,
        }
    }

    /// ファイルを読み始める。なければ None。
    pub async fn open(&self, workspace_id: Uuid, name: &str) -> Result<Option<Opened>> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => l.open(workspace_id, name).await,
            Self::S3(s) => s.open(&object_key(workspace_id, name)).await,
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

    /// ファイルがあるか。
    pub async fn exists(&self, workspace_id: Uuid, name: &str) -> Result<bool> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => l.exists(workspace_id, name).await,
            Self::S3(s) => s.exists(&object_key(workspace_id, name)).await,
        }
    }

    /// ファイルと、それを変換した画像をすべて消す（もうなければ何もしない）。先に元を消すので、変換した画像は
    /// その時点で配信されなくなる（配信のたびに元があるかを確かめる。INV-MED-09）。
    pub async fn remove(&self, workspace_id: Uuid, name: &str) -> Result<()> {
        ensure_valid(name)?;
        match self {
            Self::Local(l) => {
                l.remove(workspace_id, name).await?;
                l.remove_variants(workspace_id, name).await
            }
            Self::S3(s) => {
                s.remove(&object_key(workspace_id, name)).await?;
                s.remove_all(&variants_prefix(workspace_id, name)).await
            }
        }
    }

    /// 変換した画像を書く。
    pub async fn put_variant(
        &self,
        workspace_id: Uuid,
        original: &str,
        variant: Variant,
        bytes: &[u8],
    ) -> Result<()> {
        ensure_valid(original)?;
        match self {
            Self::Local(l) => l.put_variant(workspace_id, original, variant, bytes).await,
            Self::S3(s) => {
                s.put(&variant_key(workspace_id, original, variant), bytes)
                    .await
            }
        }
    }

    /// 変換した画像を読み始める。なければ None。元があるかは確かめない（呼ぶ側が確かめる）。
    pub async fn open_variant(
        &self,
        workspace_id: Uuid,
        original: &str,
        variant: Variant,
    ) -> Result<Option<Opened>> {
        ensure_valid(original)?;
        match self {
            Self::Local(l) => {
                open_file(
                    &l.variants_dir(workspace_id, original)
                        .join(variant.file_name()),
                )
                .await
            }
            Self::S3(s) => s.open(&variant_key(workspace_id, original, variant)).await,
        }
    }

    /// 変換した画像をすべて消す。
    pub async fn remove_variants(&self, workspace_id: Uuid, original: &str) -> Result<()> {
        ensure_valid(original)?;
        match self {
            Self::Local(l) => l.remove_variants(workspace_id, original).await,
            Self::S3(s) => s.remove_all(&variants_prefix(workspace_id, original)).await,
        }
    }

    /// 削除したワークスペースのファイルをすべて消す。なければ何もしない。
    pub async fn remove_workspace(&self, workspace_id: Uuid) -> Result<()> {
        match self {
            Self::Local(l) => l.remove_workspace(workspace_id).await,
            Self::S3(s) => s.remove_all(&workspace_prefix(workspace_id)).await,
        }
    }
}

/// 保存先の中の置き場所（S3互換の保存先の鍵。ローカルでは保存先のディレクトリからの相対パス）。名前は呼ぶ側で形を確かめたもの。
/// 下をまとめて消すための接頭辞は `/` で終わる（`ws1` の下に `ws10` を含めない）。
fn workspace_prefix(workspace_id: Uuid) -> String {
    format!("{}/", workspace_id.simple())
}

fn object_key(workspace_id: Uuid, name: &str) -> String {
    format!("{}{name}", workspace_prefix(workspace_id))
}

fn variants_prefix(workspace_id: Uuid, original: &str) -> String {
    format!(
        "{}{VARIANTS_DIR}/{}/",
        workspace_prefix(workspace_id),
        variant_stem(original)
    )
}

fn variant_key(workspace_id: Uuid, original: &str, variant: Variant) -> String {
    format!(
        "{}{}",
        variants_prefix(workspace_id, original),
        variant.file_name()
    )
}

/// 変換した画像の置き場所の名前（元のファイルの拡張子を除いた部分）。
fn variant_stem(original: &str) -> &str {
    original.split_once('.').map_or(original, |(stem, _)| stem)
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
    // 置き場所は S3互換の保存先の鍵と同じ関数から作る（並びを1か所で決める。rclone などでそのまま移せる）
    fn workspace_dir(&self, workspace_id: Uuid) -> PathBuf {
        self.root.join(workspace_prefix(workspace_id))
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

    /// 変換した画像の置き場所（元のファイルごと）。
    fn variants_dir(&self, workspace_id: Uuid, original: &str) -> PathBuf {
        self.root.join(variants_prefix(workspace_id, original))
    }

    async fn put(&self, workspace_id: Uuid, name: &str, bytes: &[u8]) -> Result<()> {
        write_atomically(&self.workspace_dir(workspace_id), name, bytes).await
    }

    async fn put_variant(
        &self,
        workspace_id: Uuid,
        original: &str,
        variant: Variant,
        bytes: &[u8],
    ) -> Result<()> {
        let dir = self.variants_dir(workspace_id, original);
        write_atomically(&dir, &variant.file_name(), bytes).await
    }

    async fn exists(&self, workspace_id: Uuid, name: &str) -> Result<bool> {
        match tokio::fs::metadata(self.workspace_dir(workspace_id).join(name)).await {
            Ok(meta) => Ok(meta.is_file()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).context("cannot read media file metadata"),
        }
    }

    async fn remove_variants(&self, workspace_id: Uuid, original: &str) -> Result<()> {
        match tokio::fs::remove_dir_all(self.variants_dir(workspace_id, original)).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("cannot remove transformed images"),
        }
    }

    async fn open(&self, workspace_id: Uuid, name: &str) -> Result<Option<Opened>> {
        open_file(&self.workspace_dir(workspace_id).join(name)).await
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

/// ワークスペースのディレクトリの中の、変換した画像を置くディレクトリの名前（保存したファイルの名前の形にはならない）。
const VARIANTS_DIR: &str = "variants";

/// 同じディレクトリの一時ファイルに書いてから名前を変える（途中までのファイルを配信しない）。
async fn write_atomically(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    tokio::fs::create_dir_all(dir)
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

async fn open_file(path: &Path) -> Result<Option<Opened>> {
    let file = match tokio::fs::File::open(path).await {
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
    async fn variants_are_removed_with_the_original() {
        let (storage, root) = temp_storage();
        let ws = Uuid::new_v4();
        let file = name();
        let other = name();
        let v = Variant {
            width: 200,
            format: Format::Webp,
        };
        storage.put(ws, &file, b"abc").await.unwrap();
        storage.put(ws, &other, b"def").await.unwrap();
        storage.put_variant(ws, &file, v, b"v").await.unwrap();
        storage.put_variant(ws, &other, v, b"w").await.unwrap();
        assert!(storage.exists(ws, &file).await.unwrap());
        assert_eq!(
            storage
                .open_variant(ws, &file, v)
                .await
                .unwrap()
                .unwrap()
                .len,
            1
        );
        storage.remove(ws, &file).await.unwrap();
        assert!(!storage.exists(ws, &file).await.unwrap());
        assert!(storage.open_variant(ws, &file, v).await.unwrap().is_none());
        // ほかの画像の変換は残る
        assert!(storage.open_variant(ws, &other, v).await.unwrap().is_some());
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
            let v = Variant {
                width: 200,
                format: Format::Png,
            };
            assert!(
                storage.put_variant(ws, bad, v, b"x").await.is_err(),
                "{bad}"
            );
            assert!(storage.open_variant(ws, bad, v).await.is_err(), "{bad}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
