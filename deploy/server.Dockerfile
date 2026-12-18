# CMSのサーバーのイメージ（公式の Docker Compose で使う。deploy/README.md）。
# ビルドの文脈はリポジトリのルート（deploy/docker-compose.yml の build.context）。

# 管理画面（Nuxt の SPA）。静的なファイルにしてサーバーのイメージに入れる。本番で Node.js は動かさない
FROM node:26-trixie-slim@sha256:d1bc497dd8ceb2b022365a924f667bca16d1cfe64079911ede70f426a8346818 AS admin
WORKDIR /src
# ルートの npm workspaces（管理画面と、共有パッケージ）
COPY package.json package-lock.json ./
COPY admin/package.json admin/
COPY cli/package.json cli/
COPY packages/converter/package.json packages/converter/
COPY packages/editor-schema/package.json packages/editor-schema/
COPY packages/nuxt/package.json packages/nuxt/
COPY packages/preview/package.json packages/preview/
RUN npm ci --ignore-scripts
COPY packages ./packages
# 管理画面が使う共有パッケージ（本文の部品の定義と、ライブプレビューのメッセージの決まり）
RUN npm run build -w @yomotsuhirasaka/editor-schema && npm run build -w @yomotsuhirasaka/preview
COPY admin ./admin
WORKDIR /src/admin
RUN npx nuxt prepare && npm run generate

# Rust のツールチェーン。リリースのビルドと、手元のチェック用のコンテナ（deploy/docker-compose.tools.yml）が同じものを使う。
# CI は最新の stable を使うので、新しい stable が出たらこの版も上げる。digest は 1.100-slim-trixie のタグの、マルチアーキテクチャの一覧の digest
FROM rust:1.100-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS toolchain
# パスキーの照合（webauthn-rs）が OpenSSL を使う
RUN apt-get update -q && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*

# 手元のチェック用（deploy/docker-compose.tools.yml）。slim のイメージには rustfmt と clippy が入っていないので足す。リリースのビルドは使わない。
# CLI の SDL の書き出しの WebAssembly（scripts/build-schema-wasm.sh）もビルドできるようにする
FROM toolchain AS checks
RUN rustup component add rustfmt clippy && rustup target add wasm32-wasip1

# 手元のチェック用のコンテナが使う段。依存の検査（deny.toml）を CI と同じ版の cargo-deny で動かせるようにする（scripts/cargo.sh deny check）。
# リリースのビルド（schema-wasm-build も）は checks から作るので、この段を使わない
FROM checks AS local-checks
# 脆弱性の情報（RustSec）の取得に git を使う
RUN apt-get update -q && apt-get install -y --no-install-recommends git ca-certificates && rm -rf /var/lib/apt/lists/*
RUN cargo install cargo-deny --locked --version 0.20.2 && rm -rf /usr/local/cargo/registry

FROM toolchain AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY server ./server
COPY crates ./crates
# 質問応答のプロンプトと回答の形（擬似LLMと同じファイルを読む。server/src/answer/format.rs）
COPY tools/mock-llm/src/format.json ./tools/mock-llm/src/format.json
RUN cargo build --release --locked -p yomi-server

# 配布するバイナリの中身（.github/workflows/release.yml が `--target dist --output type=local` で取り出す）
FROM scratch AS dist
COPY --from=build /src/target/release/yomi-server /yomi-server
COPY --from=admin /src/admin/.output/public /admin

# CLI の SDL の書き出しの WebAssembly（crates/schema-wasm。02-schema-and-delivery-api.md「SDL の書き出し」）。
# アーキテクチャによらず同じものなので、release.yml の schema-wasm のジョブが `--target schema-wasm --output type=local` で取り出す
# ビルドの手順は CI・手元と同じ scripts/build-schema-wasm.sh
FROM checks AS schema-wasm-build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY server ./server
COPY crates ./crates
COPY scripts/build-schema-wasm.sh ./scripts/
RUN scripts/build-schema-wasm.sh

FROM scratch AS schema-wasm
COPY --from=schema-wasm-build /src/cli/dist/yomi-schema.wasm /yomi-schema.wasm

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
RUN apt-get update -q && apt-get install -y --no-install-recommends libssl3t64 ca-certificates && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin yomi
COPY --from=build /src/target/release/yomi-server /usr/local/bin/yomi-server
# 設定の [admin] dist_dir で指す（deploy/init.sh が yomi-server init --admin-dist-dir で書く）
COPY --from=admin /src/admin/.output/public /usr/share/yomi-admin
# 設定ファイル・暗号化の鍵・メディアは /data に置く（ホストのディレクトリをつなぐ）
VOLUME ["/data"]
USER 10001
EXPOSE 8080
ENTRYPOINT ["yomi-server"]
CMD ["serve", "--config", "/data/config.toml"]
