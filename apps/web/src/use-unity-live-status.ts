import { useCallback, useEffect, useRef, useState } from "react";
import { unityStatus, type UnityStatusWeb } from "./api";

export interface UnityLiveStatus {
  status: UnityStatusWeb | null;
  checking: boolean;
  refresh: () => Promise<UnityStatusWeb | null>;
}

const POLL_MS = 10000;

export function useUnityLiveStatus(enabled: boolean): UnityLiveStatus {
  const [status, setStatus] = useState<UnityStatusWeb | null>(null);
  const [checked, setChecked] = useState(false);
  const refreshRef = useRef<UnityLiveStatus["refresh"] | null>(null);
  const refresh = useCallback(() => refreshRef.current?.() ?? Promise.resolve(null), []);

  useEffect(() => {
    if (!enabled) {
      setStatus(null);
      setChecked(false);
      return;
    }
    const lifetime = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    let pending: Promise<UnityStatusWeb | null> | null = null;
    const stopTimer = () => clearTimeout(timer);
    const run = () => {
      stopTimer();
      if (lifetime.signal.aborted || document.visibilityState === "hidden") return Promise.resolve(null);
      if (pending) return pending;
      pending = unityStatus({ monitor: true, signal: lifetime.signal })
        .catch(() => null)
        .then((result) => {
          if (!lifetime.signal.aborted) {
            setStatus((previous) => JSON.stringify(previous) === JSON.stringify(result) ? previous : result);
            setChecked(true);
          }
          return result;
        }).finally(() => {
          pending = null;
          if (!lifetime.signal.aborted && document.visibilityState !== "hidden") timer = setTimeout(run, POLL_MS);
        });
      return pending;
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") stopTimer();
      else void run();
    };
    const onFocus = () => { void run(); };
    refreshRef.current = run;
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("focus", onFocus);
    void run();
    return () => {
      refreshRef.current = null;
      lifetime.abort();
      stopTimer();
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onFocus);
    };
  }, [enabled]);

  return { status: enabled ? status : null, checking: enabled && !checked, refresh };
}
