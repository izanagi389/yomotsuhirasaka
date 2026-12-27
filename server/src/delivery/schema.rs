//! テンプレートの版ごとのGraphQLのスキーマ（動的スキーマ。02-schema-and-delivery-api.md、Q55, Q130）。
//!
//! - スキーマの形（型・フィールド・引数・説明）は `yomi_schema::delivery` が組み立てる。ここは、各フィールドに当てる
//!   リゾルバー（`resolvers`）と、リクエストのデータ、組み立てたスキーマのキャッシュを持つ（2026-11-30）。
//! - スキーマはマニフェストから組み立て、（テンプレート, 版）ごとにメモリに持つ。ワークスペースには、適用済みの版のスキーマを使う
//!   （移行待ちの間も配信を続ける）。
//! - 本番では、イントロスペクションを無効にする（INV-GQL-04）。深さと複雑さに上限を設ける（INV-GQL-06）。
//! - 一覧の件数は、コンテンツタイプの `listLimit` を超えない（INV-GQL-05）。
//! - 1回のリクエストで解決する記事の数に上限を設ける（一覧と参照の組み合わせで件数が掛け算で増えるため）。
//! - リゾルバーのエラーには内部の詳細を書かない。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use async_graphql::dynamic::Schema;
use sqlx::{Postgres, Transaction};
use tokio::sync::Mutex;
use uuid::Uuid;

pub use yomi_schema::delivery::QueryLimits;

use super::data::Entry;
pub use super::resolvers::ResponseMeter;
use super::resolvers::ServerResolvers;
use crate::schema::manifest::Manifest;

/// 1回のリクエストで使うもの（リクエストのデータとして渡す）。
pub struct RequestData {
    /// ワークスペースのロールに切り替えた読み取りのトランザクション。None なら、データを読まずに検証だけを行う（登録のとき）。
    pub tx: Mutex<Option<Transaction<'static, Postgres>>>,
    pub workspace_id: Uuid,
    pub media_base: String,
    /// 画像の変換で指定できる幅の一覧（`media.transform_widths`）。
    pub transform_widths: Vec<u32>,
    /// プレビューする記事（プレビュー用トークンが有効なときだけ）。1件を取るクエリ（IDとスラッグ）でだけ、公開中の版の代わりに
    /// これを返す。一覧や参照の解決には使わない（INV-PRV-01）。
    pub preview: Option<Entry>,
    /// サイト内検索と公開鍵の一覧に要る、ワークスペースの外のもの（予算・埋め込みの呼び出し・キャッシュ・共通のスキーマ）。
    /// 検証だけのとき（登録）は None。
    pub app: Option<crate::http::AppState>,
    /// トランザクションを開き直すためのワークスペースのDBの情報。検証だけのときは None。
    pub db: Option<crate::workspace_db::WorkspaceDb>,
    /// このリクエストで解決した記事の数。
    pub resolved: AtomicUsize,
    /// 解決してよい記事の数の上限。
    pub max_resolved: usize,
    /// 組み立てている応答の大きさ。
    pub response: ResponseMeter,
}

impl RequestData {
    /// 記事を `n` 件解決したことを数える。上限を超えたら、そのクエリはそこで止める。
    pub(super) fn charge(&self, n: usize) -> async_graphql::Result<()> {
        if self.resolved.fetch_add(n, Ordering::Relaxed) + n > self.max_resolved {
            return Err(async_graphql::Error::new("query resolves too many entries"));
        }
        Ok(())
    }

    /// 検証だけのとき（登録）に、文字列の変数へ入れた仮の値。実際に実行するときは None。
    pub(super) fn placeholder_text(&self) -> Option<&'static str> {
        self.app
            .is_none()
            .then_some(super::validate::PLACEHOLDER_TEXT)
    }

    /// 解決した記事の数が上限を超えたか。
    pub fn over_limit(&self) -> bool {
        self.resolved.load(Ordering::Relaxed) > self.max_resolved
    }
}

/// マニフェストからスキーマを組み立てる。
pub fn build(
    manifest: &Manifest,
    introspection: bool,
    limits: QueryLimits,
) -> anyhow::Result<Schema> {
    let resolvers = ServerResolvers::new(Arc::new(manifest.clone()));
    Ok(yomi_schema::delivery::build(
        manifest,
        &resolvers,
        introspection,
        limits,
    )?)
}

/// （組織, テンプレート, デプロイした日時）ごとのスキーマ。デプロイし直すと日時が変わるので、新しいスキーマを組み立てる。
/// テンプレートの名前は組織の中でだけ重ならないので、組織もキーに含める（INV-ORG-10）。
#[derive(Default)]
pub struct Cache {
    schemas: RwLock<HashMap<(Uuid, String, String), Arc<Schema>>>,
}

impl Cache {
    /// 持っていればそれを、なければ組み立てて返す。
    pub fn get_or_build(
        &self,
        organization_id: Uuid,
        template: &str,
        deployed_at: &str,
        manifest: &Manifest,
        introspection: bool,
        limits: QueryLimits,
    ) -> anyhow::Result<Arc<Schema>> {
        let key = (organization_id, template.to_owned(), deployed_at.to_owned());
        if let Some(s) = self.schemas.read().expect("schema cache lock").get(&key) {
            return Ok(s.clone());
        }
        let schema = Arc::new(build(manifest, introspection, limits)?);
        let mut schemas = self.schemas.write().expect("schema cache lock");
        // 同じテンプレートの古いデプロイのスキーマは、もう使わない（適用済みのワークスペースはすべて最新のものを使う）
        schemas.retain(|(o, t, _), _| *o != organization_id || t != template);
        schemas.insert(key, schema.clone());
        Ok(schema)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yomi_schema::delivery::NoResolvers;

    /// サーバーのリゾルバーを当てても、スキーマの形（SDL）は形だけのものと同じ（CLI が書き出す SDL と配信APIが一致する）。
    #[test]
    fn server_resolvers_do_not_change_the_shape() {
        let limits = QueryLimits {
            depth: 10,
            complexity: 1000,
        };
        let mut manifests = vec![yomi_schema::testing::sample()];
        for name in ["blog", "docs", "news"] {
            manifests.push(
                crate::schema::bundled::manifest_for(name, "https://example.com")
                    .expect("bundled template"),
            );
        }
        for m in &manifests {
            for introspection in [true, false] {
                let served = build(m, introspection, limits).expect("server schema");
                let shape = yomi_schema::delivery::build(m, &NoResolvers, introspection, limits)
                    .expect("shape schema");
                assert_eq!(served.sdl(), shape.sdl());
            }
        }
    }
}
