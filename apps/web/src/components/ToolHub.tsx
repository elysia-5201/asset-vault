import { useEffect, useRef, type ReactNode } from "react";
import { useI18n } from "../i18n";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";

export interface ToolHubTab<T extends string> {
  id: T;
  label: string;
  hint?: string;
  disabled?: boolean;
}

export function ToolHub<T extends string>(props: {
  id: string;
  title: string;
  tabs: ToolHubTab<T>[];
  activeTab: T;
  onSelectTab: (tab: T) => void;
  onClose: () => void;
  hidden?: boolean;
  children: ReactNode;
}) {
  const { t } = useI18n();
  const closeRef = useRef<HTMLButtonElement>(null);
  const escId = "tool-hub:" + props.id;

  useEffect(() => {
    if (props.hidden) return;
    pushEscLayer(escId);
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !isTopEscLayer(escId)) return;
      event.stopImmediatePropagation();
      props.onClose();
    };
    document.addEventListener("keydown", onEscape);
    return () => {
      dropEscLayer(escId);
      document.removeEventListener("keydown", onEscape);
    };
  }, [escId, props.hidden, props.onClose]);

  useEffect(() => {
    if (!props.hidden) closeRef.current?.focus();
  }, [props.hidden]);

  return (
    <div className="backdrop" hidden={props.hidden} onClick={props.onClose}>
      <div
        className="drawer hub-drawer"
        role="dialog"
        aria-modal="true"
        aria-label={props.title}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="drawer-head">
          <h3>{props.title}</h3>
          <span className="spacer" />
          <button type="button" className="btn" data-dialog-close ref={closeRef} onClick={props.onClose}>{t("common.close")}</button>
        </div>
        <div className="hub-layout">
          <nav className="settings-nav hub-nav" aria-label={props.title}>
            {props.tabs.map((tab) => (
              <button
                key={tab.id}
                type="button"
                className="btn"
                disabled={tab.disabled}
                aria-current={props.activeTab === tab.id ? "true" : undefined}
                title={tab.hint}
                onClick={() => props.onSelectTab(tab.id)}
              >
                {tab.label}
              </button>
            ))}
          </nav>
          <div className="hub-pane">
            {props.children}
          </div>
        </div>
      </div>
    </div>
  );
}
