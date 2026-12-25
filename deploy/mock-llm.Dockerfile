# 擬似LLMのイメージ（開発用。deploy/docker-compose.dev.yml。12-dev-environment.md）。本番では使わない。
# ビルドの文脈はリポジトリのルート。

FROM node:26-trixie-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS build
WORKDIR /src
COPY package.json package-lock.json ./
COPY tools/mock-llm/package.json tools/mock-llm/
RUN npm ci --ignore-scripts -w @yomotsuhirasaka/mock-llm
COPY tools/mock-llm ./tools/mock-llm
RUN npm run build -w @yomotsuhirasaka/mock-llm

# 実行時の依存はない（Node.js の標準の機能だけで動く）
FROM node:26-trixie-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e
WORKDIR /app
COPY --from=build /src/tools/mock-llm/package.json ./
COPY --from=build /src/tools/mock-llm/dist ./dist
USER node
ENV PORT=8080 HOST=0.0.0.0
EXPOSE 8080
CMD ["node", "dist/main.js"]
