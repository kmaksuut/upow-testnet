import React from "react";

export function UpowMark({ size = 28 }: { size?: number }) {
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
  const color = tone === "ok" ? "var(--ok)" : tone === "warn" ? "var(--warn)" : tone === "bad" ? "var(--bad)" : undefined;
  return (
    <div className="upow-card">
      <div className="upow-metric-label">{label}</div>
      <div className="upow-metric-value tabular" style={color ? { color } : undefined}>{value}</div>
      {sub ? <div className="upow-metric-sub">{sub}</div> : null}
    </div>
  );
}

export interface ChartPoint {
  height: number;
  bytes: number | null;
  utilizationPct?: number | null;
}

export function BlockSizeChart({
  points,
  onSelectHeight,
}: {
  points: ChartPoint[];
  onSelectHeight?: (height: number) => void;
}) {
  if (!points.length) {
    return <div className="upow-card" style={{ color: "var(--muted)" }}>No block size samples yet.</div>;
  }
  const maxBytes = Math.max(1024, ...points.map((p) => p.bytes ?? 0));
  return (
    <div className="upow-card" aria-label="Block size chart versus 8 MiB cap">
      <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12, color: "var(--muted)", marginBottom: 8 }}>
        <span>Block height {points[0].height} → {points[points.length - 1].height}</span>
        <span>Peak {Math.round(maxBytes / 1024)} KiB · Cap 8 MiB</span>
      </div>
      <div style={{ display: "flex", alignItems: "flex-end", gap: 3, height: 110, width: "100%" }} role="list">
        {points.map((p) => {
          const missing = p.bytes === null;
          const pct = missing ? 12 : Math.max(6, Math.round(((p.bytes ?? 0) / maxBytes) * 100));
          const capPct = p.utilizationPct ?? (p.bytes !== null ? Number(((p.bytes * 100) / 8_388_608).toFixed(2)) : null);
          const title = missing
            ? `Height ${p.height}: Body unavailable`
            : `Height ${p.height}: ${p.bytes} B (${capPct ?? 0}% of 8 MiB)`;
          return (
            <button
              key={p.height}
              type="button"
              role="listitem"
              title={title}
              aria-label={title}
              onClick={() => onSelectHeight?.(p.height)}
              style={{
                flex: 1,
                minWidth: 4,
                height: `${pct}%`,
                border: "none",
                borderRadius: "4px 4px 0 0",
                padding: 0,
                cursor: onSelectHeight ? "pointer" : "default",
                background: missing ? "var(--line)" : "var(--accent)",
                opacity: missing ? 0.45 : 0.9,
              }}
            />
          );
        })}
      </div>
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
          <button type="button" className="upow-btn" onClick={onCancel}>{cancelLabel}</button>
          <button type="button" className={danger ? "upow-btn danger" : "upow-btn primary"} onClick={onConfirm}>{confirmLabel}</button>
        </div>
      </div>
    </div>
  );
}

/** Deterministic offline visual identifier grid (never makes network calls).
 *  Note: displays full selectable address text for authoritative copy/paste verification. */
export function AddressCard({ address, label }: { address: string; label?: string }) {
  return (
    <div className="upow-card">
      {label ? <div className="upow-label">{label}</div> : null}
      <div className="mono" style={{ fontSize: 13, userSelect: "all" }}>{address}</div>
    </div>
  );
}

export function LanguageToggle({ locale, onChange }: { locale: "en" | "tr"; onChange: (l: "en" | "tr") => void }) {
  return (
    <button
      type="button"
      className="upow-btn"
      style={{ minHeight: 34, padding: "4px 10px", fontSize: 12 }}
      aria-label="Toggle language"
      onClick={() => onChange(locale === "en" ? "tr" : "en")}
    >
      {locale === "en" ? "EN / TR" : "TR / EN"}
    </button>
  );
}

export function ThemeToggle({ theme, onChange }: { theme: "dark" | "light"; onChange: (t: "dark" | "light") => void }) {
  return (
    <button
      type="button"
      className="upow-btn"
      style={{ minHeight: 34, padding: "4px 10px", fontSize: 12 }}
      aria-label="Toggle theme"
      onClick={() => onChange(theme === "dark" ? "light" : "dark")}
    >
      {theme === "dark" ? "Light" : "Dark"}
    </button>
  );
}
