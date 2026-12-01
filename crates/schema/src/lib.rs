//! テンプレートの定義と検査、配信APIの名前とスキーマの形（02-schema-and-delivery-api.md）。
//!
//! DB や組み込みJSに依存しないものだけを置く。サーバー（`yomi-server`）と、CLI が SDL を書き出すための
//! WebAssembly（02-schema-and-delivery-api.md「SDL の書き出し」）の両方で使う。

pub mod delivery;
pub mod manifest;
pub mod names;
pub mod script;
pub mod secret_names;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;
