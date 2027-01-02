import { useEffect, type CSSProperties, type ReactNode } from "react";
import { useShortcutsT } from "../i18n/modules/shortcuts";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";

type ShortcutRow = {
  keys: ReactNode;
  desc: string;
};

type ShortcutSection = {
  id: string;
  heading: string;
  rows: ShortcutRow[];
};

const KBD_STYLE: CSSProperties = {
  display: "inline-flex",
  alignItems: "center",
  justifyContent: "center",
  minWidth: 22,
  padding: "2px 6px",
  borderRadius: 6,
  border: "1px solid var(--line)",
  background: "var(--surface-pill)",
  color: "var(--fg)",
  fontSize: 11,
  fontWeight: 600,
  lineHeight: 1.35,
  boxShadow: "0 1px 0 var(--line-soft)",
  whiteSpace: "nowrap",
};

const SEP_STYLE: CSSProperties = {
  color: "var(--fg-mute)",
  fontSize: 11,
  margin: "0 3px",
};

function Keycap({ children }: { children: ReactNode }) {
  return <kbd className="mono" style={KBD_STYLE}>{children}</kbd>;
}

function Sep({ text }: { text: string }) {
  return <span style={SEP_STYLE}>{text}</span>;
}

export function ShortcutsModal(props: { onClose: () => void }) {
  const ts = useShortcutsT();
  const orLabel = ts("shortcuts.or");
  const { onClose } = props;

  useEffect(() => {
    pushEscLayer("shortcuts-modal");
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !isTopEscLayer("shortcuts-modal")) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => {
      dropEscLayer("shortcuts-modal");
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [onClose]);

  const sections: ShortcutSection[] = [
    {
      id: "global",
      heading: ts("shortcuts.section.global"),
      rows: [
        {
          keys: <><Keycap>Ctrl</Keycap><Sep text="+" /><Keycap>K</Keycap></>,
          desc: ts("shortcuts.global.search"),
        },
        {
          keys: (
            <>
              <Keycap>?</Keycap>
              <Sep text={orLabel} />
              <Keycap>Ctrl</Keycap><Sep text="+" /><Keycap>/</Keycap>
            </>
          ),
          desc: ts("shortcuts.global.help"),
        },
        {
          keys: <Keycap>Esc</Keycap>,
          desc: ts("shortcuts.global.esc"),
        },
        {
          keys: <><Keycap>Ctrl</Keycap><Sep text="+" /><Keycap>Z</Keycap></>,
          desc: ts("shortcuts.global.undo"),
        },
        {
          keys: (
            <>
              <Keycap>Ctrl</Keycap><Sep text="+" /><Keycap>Y</Keycap>
              <Sep text={orLabel} />
              <Keycap>Ctrl</Keycap><Sep text="+" /><Keycap>Shift</Keycap><Sep text="+" /><Keycap>Z</Keycap>
            </>
          ),
          desc: ts("shortcuts.global.redo"),
        },
      ],
    },
    {
      id: "detail",
      heading: ts("shortcuts.section.detail"),
      rows: [
        {
          keys: <><Keycap>←</Keycap><Sep text="/" /><Keycap>→</Keycap></>,
          desc: ts("shortcuts.detail.prevNext"),
        },
        {
          keys: <><Keycap>Ctrl</Keycap><Sep text="+" /><Keycap>S</Keycap></>,
          desc: ts("shortcuts.detail.saveNotes"),
        },
        {
          keys: <><Keycap>+</Keycap><Sep text="/" /><Keycap>-</Keycap><Sep text="/" /><Keycap>0</Keycap></>,
          desc: ts("shortcuts.detail.zoom"),
        },
      ],
    },
    {
      id: "modding",
      heading: ts("shortcuts.section.modding"),
      rows: [
        {
          keys: <Keycap>{ts("shortcuts.modding.dragCard.key")}</Keycap>,
          desc: ts("shortcuts.modding.dragCard"),
        },
        {
          keys: <Keycap>{ts("shortcuts.modding.dragTab.key")}</Keycap>,
          desc: ts("shortcuts.modding.dragTab"),
        },
        {
          keys: <Keycap>{ts("shortcuts.modding.dragSplit.key")}</Keycap>,
          desc: ts("shortcuts.modding.dragSplit"),
        },
        {
          keys: (
            <>
              <Keycap>Enter</Keycap>
              <Sep text="/" />
              <Keycap>Shift</Keycap><Sep text="+" /><Keycap>Enter</Keycap>
            </>
          ),
          desc: ts("shortcuts.modding.chatEnter"),
        },
        {
          keys: <Keycap>{ts("shortcuts.modding.chatImage.key")}</Keycap>,
          desc: ts("shortcuts.modding.chatImage"),
        },
      ],
    },
  ];

  return (
    <div
      className="backdrop"
      role="presentation"
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose();
      }}
      style={{ alignItems: "center" }}
    >
      <div
        className="drawer"
        role="dialog"
        aria-modal="true"
        aria-labelledby="shortcuts-modal-title"
        style={{
          width: "min(640px, 100%)",
          maxHeight: "min(84vh, 720px)",
          height: "auto",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
          borderRadius: "var(--radius-lg, 14px)",
          border: "1px solid var(--line)",
        }}
      >
        <div className="drawer-head">
          <div style={{ flex: 1, minWidth: 0 }}>
            <h3 id="shortcuts-modal-title">{ts("shortcuts.title")}</h3>
            <div className="hint" style={{ marginTop: 2 }}>{ts("shortcuts.subtitle")}</div>
          </div>
          <button
            type="button"
            className="btn tiny"
            data-dialog-close=""
            onClick={props.onClose}
          >
            {ts("shortcuts.close")}
          </button>
        </div>

        <div
          style={{
            overflow: "auto",
            padding: "16px 18px",
            display: "flex",
            flexDirection: "column",
            gap: 18,
          }}
        >
          {sections.map((section) => (
            <section key={section.id} style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <h4
                style={{
                  margin: 0,
                  fontSize: 12,
                  fontWeight: 650,
                  letterSpacing: "0.02em",
                  color: "var(--accent)",
                }}
              >
                {section.heading}
              </h4>
              <div
                style={{
                  border: "1px solid var(--line-soft)",
                  borderRadius: "var(--radius-md)",
                  background: "var(--bg-soft)",
                  overflow: "hidden",
                }}
              >
                {section.rows.map((row, idx) => (
                  <div
                    key={idx}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 16,
                      padding: "9px 12px",
                      borderTop: idx > 0 ? "1px solid var(--line-soft)" : undefined,
                      fontSize: 12.5,
                    }}
                  >
                    <span style={{ color: "var(--fg)", lineHeight: 1.4, minWidth: 0 }}>
                      {row.desc}
                    </span>
                    <span
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        flexWrap: "wrap",
                        justifyContent: "flex-end",
                        gap: 2,
                        flexShrink: 0,
                      }}
                    >
                      {row.keys}
                    </span>
                  </div>
                ))}
              </div>
            </section>
          ))}
        </div>

        <div
          style={{
            padding: "10px 18px",
            borderTop: "1px solid var(--line-soft)",
            background: "var(--bg-soft)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
          }}
        >
          <span className="hint">{ts("shortcuts.footerHint")}</span>
          <button type="button" className="btn tiny ghost" onClick={props.onClose}>
            {ts("shortcuts.close")}
          </button>
        </div>
      </div>
    </div>
  );
}
