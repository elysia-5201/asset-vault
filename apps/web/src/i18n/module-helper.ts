import { useCallback } from "react";
import type { MessageParams, ResolvedLocale } from "./types";
import { getActiveLocale, useI18n } from "./index";

export type LocaleEntry = Record<ResolvedLocale, string>;
export type LocaleModule = Record<string, LocaleEntry>;

function formatTemplate(template: string, params?: MessageParams): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (_match, name: string) => {
    const val = params[name];
    return val === null || val === undefined ? "" : String(val);
  });
}

export function createModuleTranslator<T extends LocaleModule>(messages: T) {
  type Key = keyof T & string;
  function tm(key: Key, params?: MessageParams, locale: ResolvedLocale = getActiveLocale()): string {
    const entry = messages[key];
    const tpl = entry?.[locale] ?? entry?.["zh-CN"] ?? key;
    return formatTemplate(tpl, params);
  }
  function useModuleT() {
    const { locale } = useI18n();
    return useCallback((key: Key, params?: MessageParams) => tm(key, params, locale), [locale]);
  }
  return { messages, tm, useModuleT };
}
