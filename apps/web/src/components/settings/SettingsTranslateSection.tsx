import type { SettingsResponse } from "../../types";
import {
  normalizeTranslateTargetPref,
  TRANSLATE_TARGET_OPTIONS,
  useI18n,
  type TranslateTargetPref,
} from "../../i18n";
import { Badge } from "../ui";

export interface TranslateDraftSlice {
  translateEnabled: boolean;
  translateTargetLang: TranslateTargetPref;
  translateProvider: "google" | "openai";
  translateApiBase: string;
  translateModel: string;
  translateApiKey: string;
  searchSynonymsCustom: string;
}

export interface SettingsTranslateSectionProps {
  hidden: boolean;
  busy: boolean;
  settings: SettingsResponse | null;
  draft: TranslateDraftSlice;
  onPatchDraft: (patch: Partial<TranslateDraftSlice>) => void;
  onChangeTranslateTarget: (next: TranslateTargetPref) => void;
  onTranslateLibrary: (force: boolean) => void;
  onSaveTranslateAndSynonyms: () => void;
}

export function SettingsTranslateSection(props: SettingsTranslateSectionProps) {
  const {
    hidden,
    busy,
    settings,
    draft,
    onPatchDraft,
    onChangeTranslateTarget,
    onTranslateLibrary,
    onSaveTranslateAndSynonyms,
  } = props;
  const { t } = useI18n();

  return (
    <section className="settings-group" id="settings-translate" hidden={hidden} aria-label={t("settings.tabTranslate")}>
      <div className="section" id="settings-synonyms">
        <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginBottom: "6px" }}>
          <h4 style={{ margin: 0 }}>{t("settings.translateSection")}</h4>
          {settings?.translateStats && (
            <Badge tone="ok">
              {t("settings.translateStats", { done: settings.translateStats.translatedTitles, total: settings.translateStats.total })}
            </Badge>
          )}
          {settings && (
            <Badge tone="muted">{t("settings.synonymsBuiltin", { count: settings.searchSynonymsBuiltinCount ?? 0 })}</Badge>
          )}
          <span className="spacer" />
          <button
            type="button"
            className="btn tiny primary"
            disabled={busy}
            onClick={() => onTranslateLibrary(false)}
          >
            {t("settings.translateAllBtn")}
          </button>
          <button
            type="button"
            className="btn tiny ghost"
            disabled={busy}
            onClick={() => onTranslateLibrary(true)}
          >
            {t("settings.retranslateAllBtn")}
          </button>
        </div>
        <label className="chk" style={{ marginTop: "4px" }}>
          <input
            type="checkbox"
            checked={draft.translateEnabled}
            disabled={busy}
            onChange={(e) => onPatchDraft({ translateEnabled: e.target.checked })}
          />
          {t("settings.autoTranslateLabel")}
        </label>
        <label className="hint" htmlFor="settings-translate-target" style={{ display: "block", marginTop: "8px" }}>
          {t("settings.translateTargetLang")}
        </label>
        <select
          id="settings-translate-target"
          value={draft.translateTargetLang}
          disabled={busy}
          onChange={(e) => onChangeTranslateTarget(normalizeTranslateTargetPref(e.target.value))}
        >
          <option value="auto">{t("settings.translateTargetAuto")}</option>
          {TRANSLATE_TARGET_OPTIONS.map((opt) => (
            <option key={opt.code} value={opt.code}>{opt.label} ({opt.code})</option>
          ))}
        </select>
        <div className="hint" style={{ marginTop: "4px" }}>
          {t("settings.translateTargetHint")}
        </div>
        <label className="hint" htmlFor="settings-translate-provider" style={{ display: "block", marginTop: "8px" }}>
          {t("settings.translateEngine")}
        </label>
        <select
          id="settings-translate-provider"
          value={draft.translateProvider}
          disabled={busy}
          onChange={(e) => onPatchDraft({
            translateProvider: e.target.value === "openai" ? "openai" : "google",
          })}
        >
          <option value="google">{t("settings.translateGoogle")}</option>
          <option value="openai">{t("settings.translateOpenAi")}</option>
        </select>
        {draft.translateProvider === "openai" && (
          <div style={{ display: "grid", gap: "6px", marginTop: "8px" }}>
            <div className="hint">{t("settings.translateReuseHint")}</div>
            <div>
              <label className="hint" htmlFor="settings-translate-api-base">{t("settings.aiApiBase")}</label>
              <input
                id="settings-translate-api-base"
                type="text"
                style={{ width: "100%", marginTop: "2px" }}
                value={draft.translateApiBase}
                disabled={busy}
                onChange={(e) => onPatchDraft({ translateApiBase: e.target.value })}
                placeholder="https://api.deepseek.com/v1 / http://127.0.0.1:11434/v1"
              />
            </div>
            <div className="row wrap" style={{ gap: "8px" }}>
              <div style={{ flex: 1, minWidth: "180px" }}>
                <label className="hint" htmlFor="settings-translate-model">{t("settings.aiModel")}</label>
                <input
                  id="settings-translate-model"
                  type="text"
                  style={{ width: "100%", marginTop: "2px" }}
                  value={draft.translateModel}
                  disabled={busy}
                  onChange={(e) => onPatchDraft({ translateModel: e.target.value })}
                  placeholder="deepseek-chat / qwen2.5:7b"
                />
              </div>
              <div style={{ flex: 1, minWidth: "180px" }}>
                <label className="hint" htmlFor="settings-translate-api-key">{t("settings.aiApiKey")}</label>
                <input
                  id="settings-translate-api-key"
                  type="password"
                  style={{ width: "100%", marginTop: "2px" }}
                  value={draft.translateApiKey}
                  disabled={busy}
                  onChange={(e) => onPatchDraft({ translateApiKey: e.target.value })}
                  placeholder={settings?.translateApiKeySet ? t("settings.aiKeyPlaceholderSet") : t("settings.aiKeyPlaceholderOpt")}
                />
              </div>
            </div>
          </div>
        )}
        <div className="hint" style={{ marginTop: "10px" }}>
          {t("settings.synonymsHint")}
        </div>
        <textarea
          id="settings-search-synonyms-custom"
          rows={4}
          style={{ width: "100%", marginTop: "6px" }}
          value={draft.searchSynonymsCustom}
          disabled={busy}
          onChange={(e) => onPatchDraft({ searchSynonymsCustom: e.target.value })}
          placeholder={"salt, solt\nblack tights, pantyhose"}
        />
        <div className="row settings-form-actions">
          <button type="button" className="btn primary" disabled={busy} onClick={onSaveTranslateAndSynonyms}>
            {t("settings.saveTranslateBtn")}
          </button>
        </div>
      </div>
    </section>
  );
}
