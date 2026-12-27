import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { localizeCategoryName } from "./categories";
import { zhCN, type MessageCatalog, type TranslationKey } from "./locales/zh-CN";
import type { LocalePreference, MessageParams, ResolvedLocale } from "./types";

export type { LocalePreference, MessageParams, ResolvedLocale, TranslationKey };
export { localizeCategoryName };

const LOCALE_STORAGE_KEY = "av.locale";

const CATALOGS: Partial<Record<ResolvedLocale, MessageCatalog>> = {
  "zh-CN": zhCN,
};

const loadingCatalogs: Partial<Record<ResolvedLocale, Promise<void>>> = {};
const catalogListeners = new Set<() => void>();

export function ensureLocaleLoaded(locale: ResolvedLocale): Promise<void> {
  if (CATALOGS[locale]) return Promise.resolve();
  const pending = loadingCatalogs[locale];
  if (pending) return pending;

  const task = (locale === "en-US"
    ? import("./locales/en-US").then((m) => {
        CATALOGS["en-US"] = m.enUS;
      })
    : locale === "ja-JP"
      ? import("./locales/ja-JP").then((m) => {
          CATALOGS["ja-JP"] = m.jaJP;
        })
      : Promise.resolve()
  )
    .then(() => {
      for (const listener of catalogListeners) listener();
    })
    .finally(() => {
      delete loadingCatalogs[locale];
    });

  loadingCatalogs[locale] = task;
  return task;
}

let currentResolvedLocale: ResolvedLocale = "zh-CN";

export function detectSystemLocale(): ResolvedLocale {
  try {
    const langs = typeof navigator !== "undefined"
      ? (navigator.languages?.length ? navigator.languages : [navigator.language])
      : [];
    for (const raw of langs) {
      const low = String(raw || "").toLowerCase();
      if (low.startsWith("ja")) return "ja-JP";
      if (low.startsWith("en")) return "en-US";
      if (low.startsWith("zh")) return "zh-CN";
    }
  } catch { /* ignore */ }
  return "zh-CN";
}

export function normalizeLocalePreference(raw: unknown): LocalePreference {
  if (raw === "system" || raw === "zh-CN" || raw === "en-US" || raw === "ja-JP") return raw;
  return "zh-CN";
}

export function resolveLocale(pref: LocalePreference): ResolvedLocale {
  return pref === "system" ? detectSystemLocale() : pref;
}

export function readStoredLocalePreference(): LocalePreference {
  try {
    const raw = localStorage.getItem(LOCALE_STORAGE_KEY);
    if (raw) return normalizeLocalePreference(raw);
  } catch { /* ignore */ }
  return "zh-CN";
}

export function getActiveLocale(): ResolvedLocale {
  return currentResolvedLocale;
}

export function translate(
  locale: ResolvedLocale,
  key: TranslationKey,
  params?: MessageParams,
): string {
  const template = CATALOGS[locale]?.[key] ?? zhCN[key] ?? key;
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (_match, name: string) => {
    const val = params[name];
    return val === null || val === undefined ? "" : String(val);
  });
}

export function formatLocalizedNumber(n: number, locale: ResolvedLocale = currentResolvedLocale): string {
  try {
    return new Intl.NumberFormat(locale).format(n);
  } catch {
    return String(n);
  }
}

export function formatLocalizedDateTime(
  iso: string | null | undefined,
  locale: ResolvedLocale = currentResolvedLocale,
): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 16).replace("T", " ");
  try {
    return new Intl.DateTimeFormat(locale, {
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    }).format(d);
  } catch {
    return iso.slice(0, 16).replace("T", " ");
  }
}

export function formatLocalizedDate(
  iso: string | null | undefined,
  locale: ResolvedLocale = currentResolvedLocale,
): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso.slice(0, 10);
  try {
    return new Intl.DateTimeFormat(locale, {
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    }).format(d);
  } catch {
    return iso.slice(0, 10);
  }
}

export function formatLocalizedRelativeTime(
  iso: string | null | undefined,
  locale: ResolvedLocale = currentResolvedLocale,
): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const diffSec = Math.round((d.getTime() - Date.now()) / 1000);
  const abs = Math.abs(diffSec);
  try {
    const rtf = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
    if (abs < 60) return rtf.format(diffSec, "second");
    if (abs < 3600) return rtf.format(Math.round(diffSec / 60), "minute");
    if (abs < 86400) return rtf.format(Math.round(diffSec / 3600), "hour");
    if (abs < 86400 * 30) return rtf.format(Math.round(diffSec / 86400), "day");
    if (abs < 86400 * 365) return rtf.format(Math.round(diffSec / (86400 * 30)), "month");
    return rtf.format(Math.round(diffSec / (86400 * 365)), "year");
  } catch {
    return formatLocalizedDate(iso, locale);
  }
}

export interface I18nContextValue {
  preference: LocalePreference;
  locale: ResolvedLocale;
  setLocalePreference: (next: LocalePreference) => void;
  translateTargetPref: TranslateTargetPref;
  translateTargetLang: TranslateTargetLang;
  setTranslateTargetPref: (next: TranslateTargetPref) => void;
  t: (key: TranslationKey, params?: MessageParams) => string;
  tc: (categoryId: string | null | undefined, fallbackName: string) => string;
  formatNumber: (n: number) => string;
  formatDate: (iso: string | null | undefined) => string;
  formatDateTime: (iso: string | null | undefined) => string;
  formatRelativeTime: (iso: string | null | undefined) => string;
}

const I18nContext = createContext<I18nContextValue>({
  preference: "zh-CN",
  locale: "zh-CN",
  setLocalePreference: () => {},
  translateTargetPref: "auto",
  translateTargetLang: "zh-CN",
  setTranslateTargetPref: () => {},
  t: (key, params) => translate("zh-CN", key, params),
  tc: (id, fallback) => localizeCategoryName(id, fallback, "zh-CN"),
  formatNumber: (n) => formatLocalizedNumber(n, "zh-CN"),
  formatDate: (iso) => formatLocalizedDate(iso, "zh-CN"),
  formatDateTime: (iso) => formatLocalizedDateTime(iso, "zh-CN"),
  formatRelativeTime: (iso) => formatLocalizedRelativeTime(iso, "zh-CN"),
});

export function I18nProvider(props: { children: ReactNode }) {
  const [preference, setPreference] = useState<LocalePreference>(readStoredLocalePreference);
  const [translateTargetPref, setTranslateTargetPrefState] = useState<TranslateTargetPref>(readStoredTranslateTargetPref);
  const [catalogVersion, setCatalogVersion] = useState(0);
  const locale = useMemo(() => resolveLocale(preference), [preference]);
  const translateTargetLang = useMemo(
    () => resolveTranslateTargetLang(translateTargetPref, locale),
    [translateTargetPref, locale],
  );

  useEffect(() => {
    const onCatalogLoaded = () => setCatalogVersion((v) => v + 1);
    catalogListeners.add(onCatalogLoaded);
    return () => {
      catalogListeners.delete(onCatalogLoaded);
    };
  }, []);

  useEffect(() => {
    if (!CATALOGS[locale]) {
      void ensureLocaleLoaded(locale).catch(() => {});
    }
  }, [locale]);

  useEffect(() => {
    currentResolvedLocale = locale;
    try {
      localStorage.setItem(LOCALE_STORAGE_KEY, preference);
    } catch { /* ignore */ }
    if (typeof document !== "undefined") {
      document.documentElement.lang = locale;
      document.title = translate(locale, "app.title");
    }
    if (typeof window !== "undefined") {
      (window as unknown as { assetVaultDesktop?: { setTrayLocale?: (l: string) => Promise<unknown> } })
        .assetVaultDesktop?.setTrayLocale?.(locale)?.catch?.(() => {});
    }
  }, [preference, locale, catalogVersion]);

  const setLocalePreference = useCallback((next: LocalePreference) => {
    const normalized = normalizeLocalePreference(next);
    currentResolvedLocale = resolveLocale(normalized);
    setPreference(normalized);
    try {
      localStorage.setItem(LOCALE_STORAGE_KEY, normalized);
    } catch { /* ignore */ }
  }, []);

  const setTranslateTargetPref = useCallback((next: TranslateTargetPref) => {
    const normalized = normalizeTranslateTargetPref(next);
    setTranslateTargetPrefState(normalized);
    writeStoredTranslateTargetPref(normalized);
  }, []);

  const value = useMemo<I18nContextValue>(() => ({
    preference,
    locale,
    setLocalePreference,
    translateTargetPref,
    translateTargetLang,
    setTranslateTargetPref,
    t: (key, params) => translate(locale, key, params),
    tc: (categoryId, fallbackName) => localizeCategoryName(categoryId, fallbackName, locale),
    formatNumber: (n) => formatLocalizedNumber(n, locale),
    formatDate: (iso) => formatLocalizedDate(iso, locale),
    formatDateTime: (iso) => formatLocalizedDateTime(iso, locale),
    formatRelativeTime: (iso) => formatLocalizedRelativeTime(iso, locale),
  }), [preference, locale, catalogVersion, setLocalePreference, translateTargetPref, translateTargetLang, setTranslateTargetPref]);

  return <I18nContext.Provider value={value}>{props.children}</I18nContext.Provider>;
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}

export type TranslateTargetLang = "zh-CN" | "zh-TW" | "en" | "ja" | "ko";
export type TranslateTargetPref = "auto" | TranslateTargetLang;

export const TRANSLATE_TARGET_OPTIONS: { code: TranslateTargetLang; label: string }[] = [
  { code: "zh-CN", label: "简体中文" },
  { code: "en", label: "English" },
  { code: "ja", label: "日本語" },
  { code: "zh-TW", label: "繁體中文" },
  { code: "ko", label: "한국어" },
];

const TRANSLATE_TARGET_KEY = "av.translateTargetLang";

export function normalizeTranslateTargetPref(raw: unknown): TranslateTargetPref {
  if (raw === "zh-CN" || raw === "zh-TW" || raw === "en" || raw === "ja" || raw === "ko") return raw;
  return "auto";
}

export function resolveTranslateTargetLang(
  pref: TranslateTargetPref | string | null | undefined,
  uiLocale: ResolvedLocale = currentResolvedLocale,
): TranslateTargetLang {
  if (pref === "zh-CN" || pref === "zh-TW" || pref === "en" || pref === "ja" || pref === "ko") return pref;
  if (uiLocale === "en-US") return "en";
  if (uiLocale === "ja-JP") return "ja";
  return "zh-CN";
}

export function readStoredTranslateTargetPref(): TranslateTargetPref {
  try {
    const raw = localStorage.getItem(TRANSLATE_TARGET_KEY);
    if (raw) return normalizeTranslateTargetPref(raw);
  } catch { /* ignore */ }
  return "auto";
}

export function writeStoredTranslateTargetPref(pref: TranslateTargetPref): void {
  try {
    localStorage.setItem(TRANSLATE_TARGET_KEY, normalizeTranslateTargetPref(pref));
  } catch { /* ignore */ }
}

export function getTranslateTargetLabel(code: string): string {
  return TRANSLATE_TARGET_OPTIONS.find((o) => o.code === code)?.label ?? code;
}

/** Check whether a cached translated string roughly matches the requested target language. */
export function matchesTranslateTargetLang(text: string | null | undefined, targetLang: TranslateTargetLang): boolean {
  const s = (text ?? "").trim();
  if (!s) return false;
  if (targetLang === "en") return !/[\u4e00-\u9fff\u3040-\u30ff\uac00-\ud7af]/.test(s);
  if (targetLang === "ja") return /[\u3040-\u30ff]/.test(s);
  if (targetLang === "ko") return /[\uac00-\ud7af]/.test(s);
  return /[\u4e00-\u9fff]/.test(s) && !/[\u3040-\u30ff]/.test(s);
}

/** Decide whether a stored translated subtitle (`title_zh`) matches the active UI/translation preference. */
export function shouldShowTranslatedSubtitle(
  titleZh: string | null | undefined,
  originalTitle: string,
  uiLocale: ResolvedLocale,
): boolean {
  const tz = (titleZh ?? "").trim();
  if (!tz || tz === originalTitle.trim()) return false;
  if (uiLocale === "zh-CN") return true;
  const pref = readStoredTranslateTargetPref();
  if (pref === "zh-CN" || pref === "zh-TW") return true;
  if (uiLocale === "en-US") {
    return !/[\u4e00-\u9fff]/.test(tz);
  }
  if (uiLocale === "ja-JP") {
    return /[\u3040-\u30ff]/.test(tz) || !/[\u4e00-\u9fff]/.test(tz);
  }
  return true;
}
