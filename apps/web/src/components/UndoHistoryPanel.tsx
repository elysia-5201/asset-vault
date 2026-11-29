import { useEffect, useRef } from "react";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { UndoBar } from "./UndoBar";

export function UndoHistoryPanel({ onClose, onChanged, onToast }: {
  onClose: () => void;
  onChanged: () => void;
  onToast: (kind: "ok" | "bad" | "info", text: string) => void;
}) {
  const close = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    close.current?.focus();
    pushEscLayer("undo-history");
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !isTopEscLayer("undo-history")) return;
      event.stopImmediatePropagation();
      onClose();
    };
    document.addEventListener("keydown", escape);
    return () => {
      dropEscLayer("undo-history");
      document.removeEventListener("keydown", escape);
    };
  }, [onClose]);

  return <div className="backdrop undo-history-backdrop" onClick={onClose}>
    <div className="drawer undo-history-dialog" role="dialog" aria-modal="true" aria-labelledby="undo-history-title" onClick={(event) => event.stopPropagation()}>
      <div className="drawer-head">
        <h3 id="undo-history-title">撤销记录</h3>
        <button type="button" className="btn" data-dialog-close onClick={onClose} ref={close}>关闭</button>
      </div>
      <div className="library-health-body">
        <p className="hint">选择要撤销的扫描应用、素材归属、批量分类或标签操作。确认后会核对受影响的记录。</p>
        <UndoBar onToast={onToast} onUndone={onChanged} showEmpty />
      </div>
    </div>
  </div>;
}
