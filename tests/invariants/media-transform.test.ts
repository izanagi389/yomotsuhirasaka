// 画像の変換の約束: INV-MED-07〜10（13-security.md「画像の変換」、2026-11-25。INV-MED-10 は 2026-12-05）
//
// 変換の設定（幅の一覧、同時に行う変換の数）を決めて、テストの舞台と同じDBにつないだ別のサーバーを起動して確かめる。
// 幅の一覧をテストの側で決めるので、サーバーの既定の一覧には頼らない。

import { expect } from "vitest";
import { inv } from "./support/inv.js";
import { driver, type ServerConfig, type StartedServer, type UploadFile, type YomiClient } from "./support/driver.js";
import { expectRefused, expectSuccess } from "./support/assert.js";
import { isSuccess } from "./support/http.js";
import { imageInfo, jpegImage, pngImage } from "./support/images.js";
import { lazyWorld } from "./support/world.js";

const world = lazyWorld();

const png = (width: number, height: number): UploadFile => ({ filename: "photo.png", bytes: pngImage(width, height), contentType: "image/png" });

interface TransformServer {
  server: StartedServer;
  yomi: YomiClient;
  /** テストの舞台のワークスペース a に、このサーバーから画像をアップロードする。 */
  upload(file: UploadFile): Promise<{ id: string; url: string }>;
  /** テストの舞台のワークスペース a のメディアを、このサーバーから削除する（使われていても削除する）。 */
  remove(mediaId: string): Promise<void>;
}

/** 画像の変換の設定を決めたサーバーを起動する。終わったら server.stop() を呼ぶ。 */
async function startTransformServer(imageTransforms: NonNullable<ServerConfig["imageTransforms"]>): Promise<TransformServer> {
  const { a } = await world();
  const server = await driver.startServer({ ...(await driver.validServerConfig()), imageTransforms });
  if (server.outcome !== "ready" || !server.client) throw new Error(`画像の変換の設定をしたサーバーが起動しない:\n${server.output}`);
  const yomi = server.client;
  const session = await yomi.login(a.editor);
  return {
    server,
    yomi,
    upload: (file) => yomi.uploadMedia(session, a.id, file),
    async remove(mediaId) {
      expectSuccess(await yomi.deleteMediaRaw(session, a.id, mediaId, { force: true }), "メディアの削除");
    },
  };
}

inv(
  "inv_med_07",
  "画像の変換は、設定した幅の一覧にない幅を指定すると行われず、出力の形式はWebPか元の形式に限られ、元の画像より大きな画像は返らない",
  async () => {
    const t = await startTransformServer({ widths: [200, 400, 800] });
    try {
      const media = await t.upload(png(600, 300));

      // 対照: 一覧の幅なら、WebP と元の形式に変換して返す
      for (const width of [200, 400]) {
        const webp = await t.yomi.fetchMediaVariantRaw(media.url, { width, format: "webp" });
        expectSuccess(webp, `幅 ${width} の WebP の取得`);
        expect(imageInfo(webp.bytes), `幅 ${width} の WebP の形式と大きさ`).toEqual({ format: "webp", width, height: width / 2 });
        const original = await t.yomi.fetchMediaVariantRaw(media.url, { width });
        expectSuccess(original, `幅 ${width} の元の形式の取得`);
        expect(imageInfo(original.bytes), `幅 ${width} の元の形式の形式と大きさ`).toEqual({ format: "png", width, height: width / 2 });
      }

      // 一覧にない幅は、変換せずに断る（元の幅と同じ幅、0、負の数、数でないものを含む）
      for (const width of [201, 300, 600, 1, 0, -200, 100_000, "abc", "200px"]) {
        for (const format of ["webp", undefined]) {
          expectRefused(await t.yomi.fetchMediaVariantRaw(media.url, { width, format }), `一覧にない幅 ${width}（形式 ${format ?? "指定なし"}）の取得`);
        }
      }

      // 元の画像より大きな幅は、元の大きさで返す
      for (const format of ["webp", undefined]) {
        const res = await t.yomi.fetchMediaVariantRaw(media.url, { width: 800, format });
        expectSuccess(res, `元より大きな幅 800（形式 ${format ?? "指定なし"}）の取得`);
        const info = imageInfo(res.bytes);
        expect(info, "元より大きな幅の応答が画像として読めない").not.toBeNull();
        expect(info!.width, "元の画像（幅 600）より大きな画像が返った").toBeLessThanOrEqual(600);
        expect(info!.height, "元の画像（高さ 300）より大きな画像が返った").toBeLessThanOrEqual(300);
      }

      // WebP と元の形式のほかは、返さない（断るか、WebP か元の形式で返す）
      for (const format of ["jpeg", "jpg", "gif", "avif", "bmp", "svg", "tiff", "WEBP2", ""]) {
        const res = await t.yomi.fetchMediaVariantRaw(media.url, { width: 200, format });
        if (!isSuccess(res)) continue;
        const info = imageInfo(res.bytes);
        expect(info, `形式 ${format} の応答が、WebP・PNG のどちらとしても読めない`).not.toBeNull();
        expect(["webp", "png"], `形式 ${format} を指定したら ${info!.format} が返った`).toContain(info!.format);
        expect(info!.width, `形式 ${format} の応答が、元の画像より大きい`).toBeLessThanOrEqual(600);
      }

      // 元の形式が JPEG の画像でも、WebP か JPEG で、元の大きさを超えずに返す
      const jpeg = await t.upload({ filename: "photo.jpg", bytes: jpegImage(), contentType: "image/jpeg" });
      const source = imageInfo((await t.yomi.fetchMediaRaw(jpeg.url)).bytes);
      expect(source?.format, "テスト用の JPEG が JPEG として保存されていない").toBe("jpeg");
      for (const format of ["webp", undefined]) {
        const res = await t.yomi.fetchMediaVariantRaw(jpeg.url, { width: 200, format });
        expectSuccess(res, `JPEG の幅 200（形式 ${format ?? "指定なし"}）の取得`);
        const info = imageInfo(res.bytes);
        expect(info?.format, `JPEG の形式 ${format ?? "指定なし"} の応答の形式`).toBe(format ?? "jpeg");
        expect(info!.width, "JPEG の元の画像より大きな画像が返った").toBeLessThanOrEqual(Math.min(200, source!.width));
      }
    } finally {
      await t.server.stop();
    }
  },
  180_000,
);

inv(
  "inv_med_08",
  "同時に行う画像の変換の数が上限に達しているとき、新しい変換の要求は503で断られる",
  async () => {
    const widths = Array.from({ length: 16 }, (_, i) => (i + 1) * 100);
    const t = await startTransformServer({ widths, maxConcurrent: 1 });
    try {
      // 変換に時間がかかるよう、大きな画像（1200万画素）を使う
      const media = await t.upload(png(4000, 3000));
      const variants = widths.flatMap((width) => [{ width, format: "webp" }, { width, format: undefined }]);
      // まだ作っていない（保存されていない）変換を、同時に要求する
      const results = await Promise.all(variants.map((v) => t.yomi.fetchMediaVariantRaw(media.url, v)));
      const statuses = results.map((r) => r.status).join(", ");

      expect(results.every((r) => isSuccess(r) || r.status === 503), `成功でも 503 でもない応答がある: ${statuses}`).toBe(true);
      expect(results.filter((r) => r.status === 503).length, `同時の変換の上限（1）を超えても 503 が返らない: ${statuses}`).toBeGreaterThan(0);
      // 対照: 上限の内側の変換は行われる
      expect(results.filter((r) => isSuccess(r)).length, `同時の変換が1つも行われない: ${statuses}`).toBeGreaterThan(0);

      // 対照: 断られた変換も、混んでいないときに要求すれば行われる
      const refused = variants.find((_, i) => results[i]!.status === 503)!;
      expectSuccess(await t.yomi.fetchMediaVariantRaw(media.url, refused), "503 で断られた変換の、後からの要求");
    } finally {
      await t.server.stop();
    }
  },
  180_000,
);

inv(
  "inv_med_09",
  "削除したメディアの変換した画像は、どの幅・形式を指定しても返らない",
  async () => {
    const widths = [200, 400];
    const t = await startTransformServer({ widths });
    try {
      const media = await t.upload(png(600, 300));
      // 削除の前に、変換した画像を作っておく（保存されたものが残っていても返さないことを確かめる）
      for (const width of widths) {
        for (const format of ["webp", undefined]) {
          expectSuccess(await t.yomi.fetchMediaVariantRaw(media.url, { width, format }), `削除の前の幅 ${width}（形式 ${format ?? "指定なし"}）の取得`);
        }
      }

      await t.remove(media.id);

      expectRefused(await t.yomi.fetchMediaRaw(media.url), "削除したメディアの元の画像の取得");
      for (const width of [...widths, 800]) {
        for (const format of ["webp", undefined, "png"]) {
          expectRefused(await t.yomi.fetchMediaVariantRaw(media.url, { width, format }), `削除したメディアの幅 ${width}（形式 ${format ?? "指定なし"}）の取得`);
        }
      }
    } finally {
      await t.server.stop();
    }
  },
  180_000,
);

inv(
  "inv_med_10",
  "削除したメディアは、保存先からファイルを消せなかったときも、元の画像も変換した画像も返らない",
  async () => {
    const widths = [200, 400];
    const t = await startTransformServer({ widths });
    // 保存先に届かないサーバー（DB は同じ）。ここから削除すると、DB では削除されるが、ファイルは保存先に残る
    const unavailable = await driver.startServer({ ...(await driver.validServerConfig()), imageTransforms: { widths }, mediaStorageUnavailable: true });
    try {
      if (unavailable.outcome !== "ready" || !unavailable.client) throw new Error(`保存先に届かないサーバーが起動しない:\n${unavailable.output}`);
      const { a } = await world();
      const media = await t.upload(png(600, 300));
      // 対照: 削除の前は、元の画像も変換した画像も返る（変換した画像は保存される）
      expectSuccess(await t.yomi.fetchMediaRaw(media.url), "削除の前の元の画像の取得");
      for (const width of widths) {
        for (const format of ["webp", undefined]) {
          expectSuccess(await t.yomi.fetchMediaVariantRaw(media.url, { width, format }), `削除の前の幅 ${width}（形式 ${format ?? "指定なし"}）の取得`);
        }
      }

      const session = await unavailable.client.login(a.editor);
      expectSuccess(await unavailable.client.deleteMediaRaw(session, a.id, media.id, { force: true }), "保存先に届かないサーバーからのメディアの削除");

      // ファイルが残っている保存先を使うサーバーからも返らない
      expectRefused(await t.yomi.fetchMediaRaw(media.url), "削除したメディアの元の画像の取得");
      for (const width of [...widths, 800]) {
        for (const format of ["webp", undefined, "png"]) {
          expectRefused(await t.yomi.fetchMediaVariantRaw(media.url, { width, format }), `削除したメディアの幅 ${width}（形式 ${format ?? "指定なし"}）の取得`);
        }
      }
    } finally {
      await unavailable.stop();
      await t.server.stop();
    }
  },
  180_000,
);
