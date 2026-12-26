//! テンプレートに書かれた関数の宣言（04-hooks.md）。関数を動かす仕組みはサーバー（`yomi_server::script`）にある。

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 関数のソースの大きさの上限（バイト）。
pub const MAX_SOURCE_BYTES: usize = 512 * 1024;

/// 関数が権限として宣言できるホスト関数（04-hooks.md「外部へのアクセス」）。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub enum Permission {
    /// 同じワークスペースの公開中の記事を読む（`yomi.content.get(id)`、`yomi.content.getReference(value)`）。
    #[serde(rename = "content.read")]
    ContentRead,
    /// 外部へHTTPで送る（`yomi.http.fetch(url, options)`）。非同期のフックだけ。宛先は `allowedHosts` に限る。
    #[serde(rename = "http.fetch")]
    HttpFetch,
    /// ワークスペースに登録した秘密を読む（`yomi.secrets.get(name)`）。非同期のフックだけ。名前は `secrets` に宣言する。
    #[serde(rename = "secrets.read")]
    SecretsRead,
}

/// テンプレートに書かれた関数（CLIがTSをJSに変換して入れる。Q49）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Script {
    /// ESモジュールのJSのソース。既定のエクスポートが関数本体。
    pub source: String,
    /// 呼べるホスト関数。ここにないものは呼べない（INV-HOOK-02）。
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// `http.fetch` で送ってよいホスト名かIPアドレス。ここにあっても、内部向けのアドレスの遮断などの
    /// 外部への送信の検査は外れない（13-security.md「外部への送信」、INV-HOOK-05）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    /// `secrets.read` で読む秘密の名前。ここにない名前は読めない（値はワークスペースに登録する）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
}
