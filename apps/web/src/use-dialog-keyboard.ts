import { useEffect } from "react";

const DIALOG_SELECTOR = ".backdrop > .drawer";
const OVERLAY_SELECTOR = '.lightbox-backdrop, [role="alertdialog"], [role="dialog"][aria-modal="true"]';
const FOCUSABLE = 'button, input, select, textarea, a[href], summary, [tabindex]';

function visible(element: HTMLElement): boolean {
  return element.isConnected && element.getClientRects().length > 0 &&
    getComputedStyle(element).visibility === "visible";
}

function stackingZ(element: HTMLElement): number {
  let node: HTMLElement | null = element;
  while (node && node !== document.body && node !== document.documentElement) {
    const z = Number(getComputedStyle(node).zIndex);
    if (Number.isFinite(z)) return z;
    node = node.parentElement;
  }
  return 0;
}

function hasOverlayAbove(dialog: HTMLElement): boolean {
  const dialogZ = stackingZ(dialog);
  for (const overlay of Array.from(document.querySelectorAll<HTMLElement>(OVERLAY_SELECTOR))) {
    if (overlay === dialog || overlay.contains(dialog) || !visible(overlay)) continue;
    if (overlay.classList.contains("lightbox-backdrop")) return true;
    const overlayZ = stackingZ(overlay);
    if (overlayZ > dialogZ) return true;
    if (overlayZ === dialogZ && Boolean(dialog.compareDocumentPosition(overlay) & Node.DOCUMENT_POSITION_FOLLOWING)) {
      return true;
    }
  }
  return false;
}

function topDialog(): HTMLElement | null {
  let top: HTMLElement | null = null;
  let level = -Infinity;
  for (const dialog of Array.from(document.querySelectorAll<HTMLElement>(DIALOG_SELECTOR))) {
    if (!visible(dialog)) continue;
    const z = Number(getComputedStyle(dialog.parentElement!).zIndex) || 0;
    if (z >= level) { level = z; top = dialog; }
  }
  return top;
}

function dialogControls(dialog: HTMLElement): HTMLElement[] {
  return Array.from(dialog.querySelectorAll<HTMLElement>(FOCUSABLE))
    .filter((element) => element.tabIndex >= 0 && !element.matches(":disabled") && visible(element));
}

function isEditableElement(target: Element | null): target is HTMLElement {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
}

function closeButton(dialog: HTMLElement): HTMLButtonElement | null {
  return dialog.querySelector<HTMLButtonElement>("button[data-dialog-close]:not(:disabled)");
}

export function useDialogKeyboard(): void {
  useEffect(() => {
    let current: HTMLElement | null = null;
    let beforeOpen: HTMLElement | null = null;
    let frame = 0;
    const restore = new Map<HTMLElement, HTMLElement | null>();
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(sync);
    };
    function sync() {
      frame = 0;
      const next = topDialog();
      if (next === current) return;
      const returnFocus = current ? restore.get(current) ?? null : null;
      if (current && !current.isConnected) restore.delete(current);
      current?.removeAttribute("aria-modal");
      current = next;
      if (!next) {
        if (returnFocus && visible(returnFocus)) returnFocus.focus({ preventScroll: true });
        return;
      }
      if (!restore.has(next)) {
        const origin = beforeOpen && !next.contains(beforeOpen) ? beforeOpen : returnFocus;
        restore.set(next, origin?.closest(".more-tools")?.querySelector("summary") ?? origin);
      }
      if (!next.hasAttribute("role")) next.setAttribute("role", "dialog");
      next.setAttribute("aria-modal", "true");
      if (returnFocus && next.contains(returnFocus) && visible(returnFocus)) {
        returnFocus.focus({ preventScroll: true });
      } else if (!next.contains(document.activeElement)) {
        const initial = closeButton(next) ?? dialogControls(next)[0] ?? next;
        if (initial === next && !next.hasAttribute("tabindex")) next.tabIndex = -1;
        initial.focus({ preventScroll: true });
      }
    }
    const originalControl = (event: Event) => {
      const element = event.target;
      if (!(element instanceof HTMLElement)) return;
      const control = element.closest<HTMLElement>(FOCUSABLE);
      if (control) beforeOpen = control;
    };
    const rememberPageFocus = (event: FocusEvent) => {
      if (!topDialog()) originalControl(event);
    };
    const keydown = (event: KeyboardEvent) => {
      const dialog = topDialog();
      if (!dialog) { originalControl(event); return; }
      if (dialog !== current) {
        if (frame) cancelAnimationFrame(frame);
        sync();
      }
      if (event.key === "Escape" && !event.isComposing) {
        if (hasOverlayAbove(dialog)) return;
        const active = document.activeElement;
        if (dialog.contains(active) && isEditableElement(active)) {
          event.preventDefault();
          event.stopImmediatePropagation();
          active.blur();
          return;
        }
        const close = closeButton(dialog);
        if (!close && !dialog.querySelector("button[data-dialog-close]")) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        close?.click();
      } else if (event.key === "Tab") {
        const controls = dialogControls(dialog);
        if (!controls.length) { event.preventDefault(); return; }
        const focused = document.activeElement;
        const atBoundary = event.shiftKey ? focused === controls[0] : focused === controls.at(-1);
        if (!dialog.contains(focused) || atBoundary) {
          event.preventDefault();
          (event.shiftKey ? controls.at(-1) : controls[0])?.focus();
        }
      } else originalControl(event);
    };
    const observer = new MutationObserver(schedule);
    observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["hidden", "style"] });
    document.addEventListener("pointerdown", originalControl, true);
    document.addEventListener("focusin", rememberPageFocus);
    document.addEventListener("keydown", keydown, true);
    schedule();
    return () => {
      if (frame) cancelAnimationFrame(frame);
      observer.disconnect();
      document.removeEventListener("pointerdown", originalControl, true);
      document.removeEventListener("focusin", rememberPageFocus);
      document.removeEventListener("keydown", keydown, true);
    };
  }, []);
}
