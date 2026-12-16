// 容量の入力（GB）とバイトの変換。API はバイトで受け渡しする（1 GB = 1024³ バイト。formatBytes と同じ数え方）。
const BYTES_PER_GB = 1024 ** 3;

export const toGigabytes = (bytes: number): string => String(bytes / BYTES_PER_GB);

/** 入力した GB をバイトにする。0以上の数でなければ null。 */
export function parseGigabytes(input: string): number | null {
  if (input.trim() === "") return null;
  const bytes = Math.round(Number(input) * BYTES_PER_GB);
  return Number.isSafeInteger(bytes) && bytes >= 0 ? bytes : null;
}
