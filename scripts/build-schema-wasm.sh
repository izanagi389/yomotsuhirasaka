#!/usr/bin/env bash
# CLI の `yomi schema sdl` が使う WebAssembly（crates/schema-wasm）をビルドし、cli/dist/yomi-schema.wasm に置く。
# WebAssembly はリポジトリに置かない（02-schema-and-delivery-api.md「SDL の書き出し」）。リリースの添付ファイルにもある。
#
#   scripts/build-schema-wasm.sh                       # この環境の cargo を使う（rustup target add wasm32-wasip1 が要る）
#   CARGO=scripts/cargo.sh scripts/build-schema-wasm.sh  # チェック用のコンテナの cargo を使う
#
# ビルドの結果はリポジトリの target/wasm に置く（チェック用のコンテナでビルドしても、手元から取り出せるように）。
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

"${CARGO:-cargo}" build --locked --release -p yomi-schema-wasm --target wasm32-wasip1 --target-dir target/wasm
mkdir -p cli/dist
cp target/wasm/wasm32-wasip1/release/yomi-schema.wasm cli/dist/yomi-schema.wasm
echo "built cli/dist/yomi-schema.wasm" >&2
