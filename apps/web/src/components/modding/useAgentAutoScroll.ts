import { useCallback, useEffect, useRef, useState, type WheelEvent } from "react";

export function useAgentAutoScroll(autoScrollDeps: readonly unknown[]) {
  const messagesBoxRef = useRef<HTMLDivElement | null>(null);
  const stickyBottomRef = useRef(true);
  const [showScrollDown, setShowScrollDown] = useState(false);

  const scrollToBottom = useCallback((force = false) => {
    const el = messagesBoxRef.current;
    if (!el) return;
    if (!force && !stickyBottomRef.current) return;
    requestAnimationFrame(() => {
      const box = messagesBoxRef.current;
      if (!box) return;
      if (!force && !stickyBottomRef.current) return;
      box.scrollTop = box.scrollHeight;
    });
  }, []);

  const jumpToBottom = useCallback(() => {
    stickyBottomRef.current = true;
    setShowScrollDown(false);
    scrollToBottom(true);
  }, [scrollToBottom]);

  const handleMessagesScroll = useCallback(() => {
    const el = messagesBoxRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (dist > 56) {
      stickyBottomRef.current = false;
      setShowScrollDown(true);
    } else if (dist < 28) {
      stickyBottomRef.current = true;
      setShowScrollDown(false);
    }
  }, []);

  const handleMessagesWheel = useCallback((e: WheelEvent<HTMLDivElement>) => {
    if (e.deltaY < 0) {
      // Immediately release sticky lock on upward wheel scroll so it never fights the user
      stickyBottomRef.current = false;
      setShowScrollDown(true);
    }
  }, []);

  useEffect(() => {
    scrollToBottom(false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...autoScrollDeps, scrollToBottom]);

  return {
    messagesBoxRef,
    stickyBottomRef,
    showScrollDown,
    setShowScrollDown,
    scrollToBottom,
    jumpToBottom,
    handleMessagesScroll,
    handleMessagesWheel,
  };
}
