//! テンプレートのマニフェストから、配信APIの SDL を作る（02-schema-and-delivery-api.md「SDL の書き出し」）。
//!
//! - `wasm32-wasip1` にビルドし、CLI（`yomi schema sdl`）が Node の WASI で動かす。ファイルやネットワークには触れない
//!   （CLI はフォルダーを渡さない）。標準入力でマニフェストの JSON を受け取り、標準出力に結果の JSON を書く。
//!   - 成功: `{"sdl": "<SDL>"}`、終了コード 0
//!   - 失敗: `{"errors": ["<場所と理由>", …]}`、終了コード 1
//! - スキーマの形は、サーバーと同じ組み立て（`yomi_schema::delivery::sdl`）で作る（値を返す処理は持たない）。
//! - デプロイと同じマニフェストの検査（`yomi_schema::manifest::validate`）を先に行い、通らなければ SDL を作らない。
//!   関数を組み込みJSで読み込めるかの検査は、サーバーでだけ行う。
//! - `unsafe` は使わない（関数を公開せず、標準入出力だけでやり取りする。2026-12-01、持ち主の判断）。

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::process::ExitCode;

use serde_json::json;
use yomi_schema::delivery;
use yomi_schema::manifest::{Manifest, validate};

/// マニフェストの JSON から SDL を作る。問題があれば、その一覧を返す。
fn sdl(manifest_json: &str) -> Result<String, Vec<String>> {
    let manifest: Manifest = serde_json::from_str(manifest_json)
        .map_err(|e| vec![format!("the manifest cannot be read: {e}")])?;
    let problems = validate(&manifest);
    if !problems.is_empty() {
        return Err(problems);
    }
    delivery::sdl(&manifest)
        .map_err(|e| vec![format!("the delivery schema cannot be built: {}", e.0)])
}

fn main() -> ExitCode {
    let mut input = String::new();
    let result = match std::io::stdin().read_to_string(&mut input) {
        Ok(_) => sdl(&input),
        Err(e) => Err(vec![format!("the manifest cannot be read: {e}")]),
    };
    let (code, body) = match result {
        Ok(sdl) => (ExitCode::SUCCESS, json!({ "sdl": sdl })),
        Err(errors) => (ExitCode::FAILURE, json!({ "errors": errors })),
    };
    match std::io::stdout().write_all(body.to_string().as_bytes()) {
        Ok(()) => code,
        Err(_) => ExitCode::FAILURE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yomi_schema::testing::sample;

    #[test]
    fn it_writes_the_sdl_of_the_shape_builder() {
        let manifest = sample();
        let json = serde_json::to_string(&manifest).expect("manifest json");
        let expected = delivery::sdl(&manifest).expect("sdl");
        assert_eq!(sdl(&json).expect("sdl"), expected);
    }

    #[test]
    fn it_reports_problems_instead_of_sdl() {
        let errors = sdl("{}").expect_err("not a manifest");
        assert!(errors[0].starts_with("the manifest cannot be read"));

        let mut manifest = sample();
        manifest.locales.clear();
        let json = serde_json::to_string(&manifest).expect("manifest json");
        let errors = sdl(&json).expect_err("no locales");
        assert!(errors.iter().any(|e| e.starts_with("locales:")));
    }
}
