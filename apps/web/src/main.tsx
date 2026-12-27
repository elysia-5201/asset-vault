import { Component, StrictMode, type ErrorInfo, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { initApi } from "./api";
import { installTauriDesktopBridge } from "./desktop-bridge";
import {
  I18nProvider,
  ensureLocaleLoaded,
  readStoredLocalePreference,
  resolveLocale,
} from "./i18n";
import { tCore } from "./i18n/modules/categories_core";
import "./styles.css";

interface ErrorBoundaryState {
  error: Error | null;
}

class ErrorBoundary extends Component<{ children: ReactNode }, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error(tCore("error.logPrefix"), error, info.componentStack);
  }

  render(): ReactNode {
    if (this.state.error) {
      return (
        <div
          role="alert"
          style={{
            minHeight: "100vh",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            background: "#111318",
            color: "#e6e8ee",
            padding: "24px",
            fontFamily: "system-ui, -apple-system, sans-serif",
          }}
        >
          <div
            style={{
              maxWidth: "520px",
              width: "100%",
              background: "#1a1d24",
              border: "1px solid #2b303c",
              borderRadius: "10px",
              padding: "24px",
              boxShadow: "0 12px 32px rgba(0, 0, 0, 0.45)",
            }}
          >
            <h1 style={{ margin: "0 0 10px", fontSize: "18px", fontWeight: 600 }}>
              {tCore("error.title")}
            </h1>
            <p style={{ margin: "0 0 16px", fontSize: "13px", color: "#a4abb8", lineHeight: 1.6 }}>
              {this.state.error.message || tCore("error.fallback")}
            </p>
            <button
              type="button"
              onClick={() => window.location.reload()}
              style={{
                background: "#3b82f6",
                color: "#fff",
                border: "none",
                borderRadius: "6px",
                padding: "8px 16px",
                fontSize: "13px",
                fontWeight: 500,
                cursor: "pointer",
              }}
            >
              {tCore("error.reload")}
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

async function boot(): Promise<void> {
  installTauriDesktopBridge();
  await Promise.all([
    initApi(),
    ensureLocaleLoaded(resolveLocale(readStoredLocalePreference())).catch(() => {}),
  ]);
  const el = document.getElementById("root");
  if (!el) throw new Error(tCore("error.rootMissing"));
  createRoot(el).render(
    <StrictMode>
      <ErrorBoundary>
        <I18nProvider>
          <App />
        </I18nProvider>
      </ErrorBoundary>
    </StrictMode>,
  );
}

void boot();
