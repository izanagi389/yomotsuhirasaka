#!/usr/bin/env bash
# テスト用の S3互換の保存先（SeaweedFS。MinIO は配布が止まったため）を起動し、待ち受けるまで待つ（CI 用）。
# 127.0.0.1:8333 で、バケット media を持つ。鍵は環境変数 S3_ACCESS_KEY_ID / S3_SECRET_ACCESS_KEY（テスト専用の値）。
# 手元では deploy/docker-compose.tools.yml の seaweedfs（同じイメージ）を使う。
set -euo pipefail

image="chrislusf/seaweedfs:4.56@sha256:01e431db4f26c46be5c9a038e52931e7a067066b4d1fa3cbf08f720481f8466d"
docker run -d --name s3 -p 127.0.0.1:8333:8333 --tmpfs /data \
  -e AWS_ACCESS_KEY_ID="$S3_ACCESS_KEY_ID" -e AWS_SECRET_ACCESS_KEY="$S3_SECRET_ACCESS_KEY" \
  "$image" mini -dir=/data -bucket=media >/dev/null
for _ in $(seq 1 60); do
  docker exec s3 nc -z 127.0.0.1 8333 && exit 0
  sleep 1
done
docker logs s3 >&2
exit 1
