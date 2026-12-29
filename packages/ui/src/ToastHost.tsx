import React, { useEffect, useRef } from "react";
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from "./icons";

export type ToastTone = "ok" | "warn" | "bad" | "info";

export interface ToastItem {
  id: string;
  tone: ToastTone;
  message: string;
  createdAt: number;
  durationMs?: number;
}

function SingleToast({
  toast,
  onDismiss,
}: {
  toast: ToastItem;
  onDismiss: (id: string) => void;
}) {
  const remainingRef = useRef<number>(toast.durationMs ?? 2500);
  const startedAtRef = useRef<number>(Date.now());
  const timerRef = useRef<number | null>(null);

  const clear = () => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  };

  const start = () => {
    clear();
    startedAtRef.current = Date.now();
    timerRef.current = window.setTimeout(() => onDismiss(toast.id), Math.max(0, remainingRef.current));
  };

  const pause = () => {
    if (timerRef.current !== null) {
      remainingRef.current = Math.max(0, remainingRef.current - (Date.now() - startedAtRef.current));
      clear();
    }
  };

  useEffect(() => {
    start();
    return clear;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [toast.id]);

  const Icon =
    toast.tone === "ok"
      ? CheckCircle2
      : toast.tone === "warn"
        ? AlertTriangle
        : toast.tone === "bad"
          ? AlertCircle
          : Info;
  const color =
    toast.tone === "ok"
      ? "var(--ok)"
      : toast.tone === "warn"
        ? "var(--warn)"
        : toast.tone === "bad"
          ? "var(--bad)"
          : "var(--accent)";

  return (
    <div
      className={`upow-toast ${toast.tone}`}
      role={toast.tone === "bad" ? "alert" : "status"}
      onMouseEnter={pause}
      onMouseLeave={start}
      onFocus={pause}
      onBlur={start}
    >
      <Icon size={16} style={{ color, flex: "none", marginTop: 2 }} />
      <span className="upow-selectable" style={{ flex: 1, overflowWrap: "anywhere" }}>
        {toast.message}
      </span>
      <button
        type="button"
        aria-label="Dismiss notification"
        onClick={() => onDismiss(toast.id)}
        style={{
          background: "none",
          border: "none",
          padding: 0,
          color: "var(--muted)",
          cursor: "pointer",
          display: "inline-flex",
        }}
      >
        <X size={14} />
      </button>
    </div>
  );
}

export function ToastHost({
  toasts,
  onDismiss,
}: {
  toasts: ToastItem[];
  onDismiss: (id: string) => void;
}) {
  return (
    <div className="upow-toast-host" aria-live="polite" aria-atomic="false">
      {toasts.map((item) => (
        <SingleToast key={item.id} toast={item} onDismiss={onDismiss} />
      ))}
    </div>
  );
}
