import type { InjectionKey } from "vue";

/** 記事の編集画面が渡す、未保存の変更をすぐに保存する関数（保存できなければ false）。 */
export const FLUSH_DRAFT: InjectionKey<() => Promise<boolean>> = Symbol("flushDraft");
