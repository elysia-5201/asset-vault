export type ResolvedLocale = "zh-CN" | "en-US" | "ja-JP";
export type LocalePreference = "system" | ResolvedLocale;

export type MessageParams = Record<string, string | number | boolean | null | undefined>;

export const SUPPORTED_LOCALES: readonly { id: LocalePreference; nativeLabel: string }[] = [
  { id: "system", nativeLabel: "System" },
  { id: "zh-CN", nativeLabel: "简体中文" },
  { id: "ja-JP", nativeLabel: "日本語" },
  { id: "en-US", nativeLabel: "English" },
];
