import React from "react";

export function UpowMark({ size = 24 }: { size?: number }) {
  return (
    <svg aria-hidden="true" width={size} height={size} viewBox="0 0 256 256" style={{ flex: "none" }}>
      <circle cx="128" cy="128" r="128" fill="#ffb38b" />
      <path d="M78 76v55a50 50 0 0 0 100 0V76" stroke="#392018" strokeWidth="25" strokeLinecap="round" fill="none" />
      <path d="M128 88l15 15-15 15-15-15z" fill="#392018" />
    </svg>
  );
}

export function StatusBadge({
  tone = "default",
  children,
  title,
}: {
  tone?: "default" | "ok" | "warn" | "bad" | "accent";
  children: React.ReactNode;
  title?: string;
}) {
  const cls = tone === "default" ? "upow-badge" : `upow-badge ${tone}`;
  return (
    <span className={cls} title={title}>
      {children}
    </span>
  );
}

export function MetricCard({
  label,
  value,
  sub,
  tone,
}: {
  label: string;
  value: React.ReactNode;
  sub?: React.ReactNode;
  tone?: "ok" | "warn" | "bad";
}) {
  const color =
    tone === "ok"
      ? "var(--ok)"
      : tone === "warn"
        ? "var(--warn)"
        : tone === "bad"
          ? "var(--bad)"
          : undefined;
  return (
    <div className="upow-metric-tile">
      <div className="upow-metric-label upow-no-select">{label}</div>
      <div className="upow-metric-value tabular upow-selectable" style={color ? { color } : undefined}>
        {value}
      </div>
      {sub ? <div className="upow-metric-sub upow-selectable">{sub}</div> : null}
    </div>
  );
}

export function ConfirmDialog({
  open,
  title,
  body,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  danger = false,
  onConfirm,
  onCancel,
}: {
  open: boolean;
  title: string;
  body: React.ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  danger?: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  if (!open) return null;
  return (
    <div className="upow-modal-backdrop" role="dialog" aria-modal="true" aria-label={title}>
      <div className="upow-modal">
        <h3 style={{ marginTop: 0 }}>{title}</h3>
        <div style={{ marginBottom: 20, fontSize: 14, color: "var(--muted)" }}>{body}</div>
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="upow-btn" onClick={onCancel}>
            {cancelLabel}
          </button>
          <button
            type="button"
            className={danger ? "upow-btn danger" : "upow-btn primary"}
            onClick={onConfirm}
          >
            {confirmLabel}
          </button>
        </div>
      </div>
    </div>
  );
}

export function AddressCard({ address, label }: { address: string; label?: string }) {
  return (
    <div className="upow-card">
      {label ? <div className="upow-label">{label}</div> : null}
      <div className="mono upow-selectable" style={{ fontSize: 13 }}>
        {address}
      </div>
    </div>
  );
}
