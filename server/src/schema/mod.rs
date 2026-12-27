//! テンプレート（スキーマ）: マニフェスト、差分、ワークスペースへの移行、デプロイ（02-schema-and-delivery-api.md）。

pub mod bundled;
pub mod deploy;
pub mod deploy_queue;
pub mod diff;
pub mod erasure;
mod forget;
pub mod leftovers;
pub use yomi_schema::manifest;
pub mod migrate;
pub mod narrowing;
pub mod switch;
