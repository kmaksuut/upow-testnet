import React from "react";
import { createRoot } from "react-dom/client";
import "@upow/ui/theme.css";
import "./styles.css";
import { App } from "./App";

interface ErrorBoundaryState {
  error: Error | null;
}

class ErrorBoundary extends React.Component<{ children: React.ReactNode }, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: React.ErrorInfo): void {
    console.error("Desktop UI ErrorBoundary caught:", error, info);
  }

  render() {
    if (this.state.error) {
      return (
        <div style={{ padding: 28, fontFamily: "system-ui, sans-serif", color: "var(--ink, #f2f2f3)", background: "var(--bg, #111214)", minHeight: "100vh" }}>
          <div style={{ maxWidth: 680, margin: "40px auto", padding: 20, border: "1px solid #d16b5f", borderRadius: 12, background: "var(--panel, #191b1f)" }}>
            <h1 style={{ marginTop: 0, fontSize: 18 }}>U-PoW Node Studio encountered a display error</h1>
            <p style={{ fontSize: 13, color: "var(--muted, #a7abb3)" }}>Your local node and wallet files are unaffected.</p>
            <pre style={{ fontSize: 12, whiteSpace: "pre-wrap", overflowX: "auto", padding: 12, borderRadius: 8, background: "rgba(0,0,0,0.3)" }}>
              {String(this.state.error.message || this.state.error)}
            </pre>
            <button
              type="button"
              onClick={() => window.location.reload()}
              style={{ marginTop: 12, padding: "8px 16px", borderRadius: 8, border: "1px solid #c98657", background: "#c98657", color: "#111214", fontWeight: 600, cursor: "pointer" }}
            >
              Reload interface
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <React.StrictMode>
      <ErrorBoundary>
        <App />
      </ErrorBoundary>
    </React.StrictMode>
  );
}
