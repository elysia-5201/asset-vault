import {
  AI_PROVIDER_PRESETS,
  getAiProviderPreset,
  localizeAiProvider,
  type AiProviderPreset,
} from "../../ai-providers";
import type {
  AiProviderSavedProfile,
  SettingsResponse,
  UnityWritePolicy,
} from "../../types";
import { useI18n } from "../../i18n";
import { Badge } from "../ui";

export interface AiVendorDraft {
  apiBase: string;
  model: string;
  apiKey: string;
}

export interface SettingsAiSectionProps {
  hidden: boolean;
  busy: boolean;
  settings: SettingsResponse | null;
  selectedVendor: string;
  onSelectVendor: (vendorId: string) => void;
  isVendorConfigured: (vendorId: string) => boolean;
  activeVendorPreset: AiProviderPreset;
  activeVendorDraft: AiVendorDraft;
  activeVendorSaved: AiProviderSavedProfile | undefined;
  patchVendorDraft: (vendorId: string, patch: Partial<AiVendorDraft>) => void;
  onClearAiKey: () => void;
  aiWritePolicy: UnityWritePolicy;
  onChangeAiWritePolicy: (next: UnityWritePolicy) => void;
  aiAutoSnapshot: boolean;
  onToggleAiAutoSnapshot: (next: boolean) => void;
  aiAutoClassifyOnImport: boolean;
  onToggleAiAutoClassifyOnImport: (next: boolean) => void;
  aiAutoFindBoothOnImport: boolean;
  onToggleAiAutoFindBoothOnImport: (next: boolean) => void;
  aiCustomInstructions: string;
  onChangeAiCustomInstructions: (v: string) => void;
  onSaveAiCustomInstructions: () => void;
  aiTestResult: { ok: boolean; text: string } | null;
  aiTesting: boolean;
  onSaveAiProvider: () => void;
  onTestAiConnection: () => void;
  mcpUrl: string;
  onCopyMcpText: (text: string) => void;
}

export function SettingsAiSection(props: SettingsAiSectionProps) {
  const {
    hidden,
    busy,
    settings,
    selectedVendor,
    onSelectVendor,
    isVendorConfigured,
    activeVendorPreset,
    activeVendorDraft,
    activeVendorSaved,
    patchVendorDraft,
    onClearAiKey,
    aiWritePolicy,
    onChangeAiWritePolicy,
    aiAutoSnapshot,
    onToggleAiAutoSnapshot,
    aiAutoClassifyOnImport,
    onToggleAiAutoClassifyOnImport,
    aiAutoFindBoothOnImport,
    onToggleAiAutoFindBoothOnImport,
    aiCustomInstructions,
    onChangeAiCustomInstructions,
    onSaveAiCustomInstructions,
    aiTestResult,
    aiTesting,
    onSaveAiProvider,
    onTestAiConnection,
    mcpUrl,
    onCopyMcpText,
  } = props;
  const { t, locale } = useI18n();

  return (
    <section className="settings-group" id="settings-ai" hidden={hidden} aria-label={t("settings.tabAi")}>
      <div className="section" id="settings-ai-providers">
        <div className="row wrap" style={{ gap: "6px", alignItems: "center", marginBottom: "6px" }}>
          <h4 style={{ margin: 0 }}>{t("settings.aiSection")}</h4>
          {settings?.agentProvider && (
            <Badge tone={settings?.agentApiKeySet || (settings.agentProvider === "ollama" && settings.agentApiBase) ? "ok" : "muted"}>
              {t("settings.aiActive")}{localizeAiProvider(getAiProviderPreset(settings.agentProvider), locale).name}{settings.agentModel ? ` · ${settings.agentModel}` : ""}
            </Badge>
          )}
        </div>
        <div className="hint">{t("settings.aiHint")}</div>
        <div className="row" style={{ gap: "8px", alignItems: "center", marginTop: "8px" }}>
          <select
            id="settings-ai-vendor"
            aria-label={t("settings.aiSection")}
            style={{ flex: 1, minWidth: "220px" }}
            value={selectedVendor}
            disabled={busy}
            onChange={(e) => onSelectVendor(e.target.value)}
          >
            {AI_PROVIDER_PRESETS.map((p) => {
              const configured = isVendorConfigured(p.id);
              const loc = localizeAiProvider(p, locale);
              return (
                <option key={p.id} value={p.id}>
                  {loc.name}{configured ? ` · ✓ ${t("common.configured")}` : ""}
                </option>
              );
            })}
          </select>
          {isVendorConfigured(selectedVendor) && (
            <Badge tone="ok">{t("common.configured")}</Badge>
          )}
        </div>
        <div className="hint" style={{ marginTop: "6px" }}>
          {localizeAiProvider(activeVendorPreset, locale).name}: {localizeAiProvider(activeVendorPreset, locale).hint}
        </div>
        <div style={{ display: "grid", gap: "8px", marginTop: "8px" }}>
          <div>
            <label className="hint" htmlFor="settings-ai-api-base">{t("settings.aiApiBase")}</label>
            <input
              id="settings-ai-api-base"
              type="text"
              style={{ width: "100%", marginTop: "2px" }}
              value={activeVendorDraft.apiBase}
              disabled={busy}
              onChange={(e) => patchVendorDraft(selectedVendor, { apiBase: e.target.value })}
              placeholder={activeVendorPreset.defaultBase || "https://api.example.com/v1"}
            />
          </div>
          <div>
            <label className="hint" htmlFor="settings-ai-model">{t("settings.aiModel")}</label>
            <input
              id="settings-ai-model"
              type="text"
              style={{ width: "100%", marginTop: "2px" }}
              value={activeVendorDraft.model}
              disabled={busy}
              onChange={(e) => patchVendorDraft(selectedVendor, { model: e.target.value })}
              placeholder={activeVendorPreset.models[0] || t("settings.aiModel")}
            />
            {activeVendorPreset.models.length > 0 && (
              <div className="ai-model-chips">
                {activeVendorPreset.models.map((m) => (
                  <button
                    key={m}
                    type="button"
                    className={"ai-model-chip" + (activeVendorDraft.model === m ? " active" : "")}
                    onClick={() => patchVendorDraft(selectedVendor, { model: m })}
                  >
                    {m}
                  </button>
                ))}
              </div>
            )}
          </div>
          <div>
            <div className="row" style={{ gap: "6px", alignItems: "center" }}>
              <label className="hint" htmlFor="settings-ai-api-key">
                {t("settings.aiApiKey")}{activeVendorSaved?.apiKeySet ? ` (${t("common.configured")})` : ""}
              </label>
              <span className="spacer" />
              {activeVendorSaved?.apiKeySet && (
                <button
                  type="button"
                  className="btn tiny ghost"
                  disabled={busy}
                  onClick={onClearAiKey}
                >
                  {t("settings.aiClearKey")}
                </button>
              )}
            </div>
            <input
              id="settings-ai-api-key"
              type="password"
              style={{ width: "100%", marginTop: "2px" }}
              value={activeVendorDraft.apiKey}
              disabled={busy}
              onChange={(e) => patchVendorDraft(selectedVendor, { apiKey: e.target.value })}
              placeholder={
                activeVendorSaved?.apiKeySet
                  ? t("settings.aiKeyPlaceholderSet")
                  : activeVendorPreset.needsKey
                    ? t("settings.aiKeyPlaceholderReq")
                    : t("settings.aiKeyPlaceholderOpt")
              }
            />
          </div>
        </div>
        <div style={{ marginTop: "8px" }}>
          <div className="row wrap" style={{ gap: "8px", alignItems: "center" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{t("settings.aiWritePolicy")}</span>
            <div className="agent-policy-seg" role="group" aria-label={t("settings.aiWritePolicy")}>
              {(
                [
                  ["readonly", t("agent.policyReadonly"), t("agent.policyReadonlyTip")],
                  ["approve", t("agent.policyApprove"), t("agent.policyApproveTip")],
                  ["auto", t("agent.policyAuto"), t("agent.policyAutoTip")],
                ] as const
              ).map(([val, label, tip]) => (
                <button
                  key={val}
                  type="button"
                  className={`agent-policy-btn tone-${val}${aiWritePolicy === val ? " active" : ""}`}
                  disabled={busy}
                  aria-pressed={aiWritePolicy === val}
                  title={tip}
                  onClick={() => onChangeAiWritePolicy(val)}
                >
                  {label}
                </button>
              ))}
            </div>
          </div>
          <div className="hint" style={{ marginTop: "3px" }}>{t("settings.aiWritePolicyHint")}</div>
        </div>
        <label className="chk" style={{ marginTop: "6px" }}>
          <input
            type="checkbox"
            checked={aiAutoSnapshot}
            disabled={busy}
            onChange={(e) => onToggleAiAutoSnapshot(e.target.checked)}
          />
          {t("settings.aiAutoSnapshot")}
        </label>
        <label className="chk" style={{ marginTop: "6px" }}>
          <input
            type="checkbox"
            checked={aiAutoClassifyOnImport}
            disabled={busy}
            onChange={(e) => onToggleAiAutoClassifyOnImport(e.target.checked)}
          />
          {t("settings.aiAutoClassifyOnImport")}
        </label>
        <label className="chk" style={{ marginTop: "6px" }}>
          <input
            type="checkbox"
            checked={aiAutoFindBoothOnImport}
            disabled={busy}
            onChange={(e) => onToggleAiAutoFindBoothOnImport(e.target.checked)}
          />
          {t("settings.aiAutoFindBoothOnImport")}
        </label>
        <div style={{ marginTop: "8px" }}>
          <label className="hint" htmlFor="settings-ai-custom-instructions">
            {t("settings.aiCustomInstructions")}
          </label>
          <textarea
            id="settings-ai-custom-instructions"
            rows={3}
            style={{ width: "100%", marginTop: "2px", resize: "vertical" }}
            value={aiCustomInstructions}
            disabled={busy}
            onChange={(e) => onChangeAiCustomInstructions(e.target.value)}
            placeholder={t("settings.aiCustomInstructionsPlaceholder")}
          />
          <div className="row wrap" style={{ gap: "8px", alignItems: "center", marginTop: "4px" }}>
            <span className="hint" style={{ flex: 1, minWidth: 0 }}>
              {t("settings.aiCustomInstructionsHint")}
            </span>
            <button
              type="button"
              className="btn tiny"
              disabled={busy || aiCustomInstructions === (settings?.agentCustomInstructions ?? "")}
              onClick={onSaveAiCustomInstructions}
            >
              {t("agent.prefsSave")}
            </button>
          </div>
        </div>
        {aiTestResult && (
          <div className={"notice " + (aiTestResult.ok ? "ok" : "bad")} style={{ marginTop: "8px" }}>
            {aiTestResult.text}
          </div>
        )}
        <div className="row wrap settings-form-actions" style={{ gap: "8px" }}>
          <button type="button" className="btn primary" disabled={busy} onClick={onSaveAiProvider}>
            {t("settings.aiSaveEnable")}
          </button>
          <button type="button" className="btn" disabled={busy || aiTesting} onClick={onTestAiConnection}>
            {aiTesting ? t("settings.aiTesting") : `🔌 ${t("settings.aiTest")}`}
          </button>
        </div>
        <div
          style={{
            marginTop: "12px",
            paddingTop: "10px",
            borderTop: "1px solid var(--line)",
            display: "grid",
            gap: "6px",
          }}
        >
          <div style={{ fontWeight: 600, fontSize: "13px" }}>{t("settings.mcpServerTitle")}</div>
          <div className="hint">{t("settings.mcpServerHint")}</div>
          <div className="row wrap" style={{ gap: "6px", alignItems: "center" }}>
            <input
              type="text"
              readOnly
              className="mono"
              aria-label={t("settings.mcpServerTitle")}
              style={{ flex: 1, minWidth: "220px" }}
              value={mcpUrl}
              onFocus={(e) => e.currentTarget.select()}
            />
            <button type="button" className="btn tiny" onClick={() => onCopyMcpText(mcpUrl)}>
              {t("settings.mcpCopyUrl")}
            </button>
            <button
              type="button"
              className="btn tiny"
              onClick={() => onCopyMcpText(
                JSON.stringify({ mcpServers: { "asset-vault": { type: "http", url: mcpUrl } } }, null, 2),
              )}
            >
              {t("settings.mcpCopyConfig")}
            </button>
          </div>
        </div>
      </div>
    </section>
  );
}
