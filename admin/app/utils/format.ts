/** 今から `days` 日後の時刻（RFC 3339、秒まで）。 */
export function rfc3339InDays(days: number): string {
  return new Date(Date.now() + days * 86400_000).toISOString().replace(/\.\d{3}Z$/, "Z");
}

/** 日時を、画面の言語で短く表示する。 */
export function formatDateTime(iso: string, locale: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short" }).format(date);
}
