import React from "react";

export interface PaginationBarProps {
  offset: number;
  limit: number;
  itemCount: number;
  total?: number | null;
  hasPrev: boolean;
  hasNext: boolean;
  pageSizeOptions?: number[];
  partialNote?: string;
  busy?: boolean;
  compact?: boolean;
  label?: string;
  onPageChange: (nextOffset: number) => void;
  onPageSizeChange?: (nextLimit: number) => void;
}

function buildPageWindow(currentPage: number, totalPages: number): Array<number | "ellipsis"> {
  if (totalPages <= 7) {
    return Array.from({ length: totalPages }, (_, i) => i + 1);
  }
  const pages = new Set<number>([1, totalPages, currentPage]);
  if (currentPage - 1 > 1) pages.add(currentPage - 1);
  if (currentPage + 1 < totalPages) pages.add(currentPage + 1);
  if (currentPage <= 3) {
    pages.add(2);
    pages.add(3);
    pages.add(4);
  } else if (currentPage >= totalPages - 2) {
    pages.add(totalPages - 3);
    pages.add(totalPages - 2);
    pages.add(totalPages - 1);
  }
  const sorted = [...pages].filter((p) => p >= 1 && p <= totalPages).sort((a, b) => a - b);
  const out: Array<number | "ellipsis"> = [];
  for (let i = 0; i < sorted.length; i += 1) {
    if (i > 0 && sorted[i] - sorted[i - 1] > 1) {
      out.push("ellipsis");
    }
    out.push(sorted[i]);
  }
  return out;
}

export function PaginationBar({
  offset,
  limit,
  itemCount,
  total = null,
  hasPrev,
  hasNext,
  pageSizeOptions,
  partialNote,
  busy = false,
  compact = false,
  label = "Pagination",
  onPageChange,
  onPageSizeChange,
}: PaginationBarProps) {
  const safeLimit = Math.max(1, limit);
  const safeOffset = Math.max(0, offset);
  const hasExactTotal = typeof total === "number" && Number.isFinite(total) && total >= 0;

  // Hide pager when showing a single complete page (still allow size selector if caller wants? Per R13: avoid rendering pager for a short, complete single page).
  if (safeOffset === 0 && !hasNext && !hasPrev && (!hasExactTotal || total <= safeLimit)) {
    return null;
  }

  const start = itemCount > 0 ? safeOffset + 1 : 0;
  const end = safeOffset + itemCount;
  const rangeText = hasExactTotal
    ? `${start.toLocaleString("en-US")}–${end.toLocaleString("en-US")} of ${total.toLocaleString("en-US")}`
    : `${start.toLocaleString("en-US")}–${end.toLocaleString("en-US")}`;

  const totalPages = hasExactTotal ? Math.max(1, Math.ceil(total / safeLimit)) : null;
  const currentPage = Math.min(totalPages ?? Number.MAX_SAFE_INTEGER, Math.floor(safeOffset / safeLimit) + 1);
  const pageWindow = totalPages !== null && !compact ? buildPageWindow(currentPage, totalPages) : [];

  const go = (next: number) => {
    const clamped = hasExactTotal
      ? Math.max(0, Math.min(Math.max(0, (totalPages! - 1) * safeLimit), next))
      : Math.max(0, next);
    if (clamped !== safeOffset) onPageChange(clamped);
  };

  return (
    <nav
      aria-label={label}
      className="upow-pagination"
      style={{
        display: "flex",
        flexWrap: "wrap",
        alignItems: "center",
        justifyContent: "space-between",
        gap: "8px 12px",
        marginTop: 12,
        paddingTop: 10,
        borderTop: "1px solid var(--line-subtle)",
        fontSize: 12,
      }}
    >
      <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
        <span aria-live="polite" className="tabular" style={{ color: "var(--muted)" }}>
          Showing {rangeText}
        </span>
        {partialNote && (
          <span style={{ color: "var(--warn)", fontSize: 11.5 }}>{partialNote}</span>
        )}
        {onPageSizeChange && pageSizeOptions && pageSizeOptions.length > 0 && (
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, color: "var(--muted)" }}>
            <span>Rows</span>
            <select
              className="upow-select"
              aria-label={`${label} rows per page`}
              disabled={busy}
              value={safeLimit}
              onChange={(e) => {
                const nextLimit = Number(e.target.value);
                if (Number.isFinite(nextLimit) && nextLimit > 0) {
                  onPageSizeChange(nextLimit);
                }
              }}
              style={{ width: "auto", minHeight: 28, padding: "2px 8px", fontSize: 12 }}
            >
              {pageSizeOptions.map((opt) => (
                <option key={opt} value={opt}>
                  {opt}
                </option>
              ))}
            </select>
          </label>
        )}
      </div>

      <div style={{ display: "flex", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
        {hasExactTotal && (
          <button
            type="button"
            className="upow-btn sm"
            aria-label={`First page of ${label}`}
            disabled={busy || !hasPrev || safeOffset === 0}
            onClick={() => go(0)}
          >
            First
          </button>
        )}
        <button
          type="button"
          className="upow-btn sm"
          aria-label={`Previous page of ${label}`}
          disabled={busy || !hasPrev}
          onClick={() => go(Math.max(0, safeOffset - safeLimit))}
        >
          Previous
        </button>

        {pageWindow.map((entry, idx) =>
          entry === "ellipsis" ? (
            <span key={`el-${idx}`} aria-hidden="true" style={{ padding: "0 4px", color: "var(--muted)" }}>
              …
            </span>
          ) : (
            <button
              key={entry}
              type="button"
              className={`upow-btn sm${entry === currentPage ? " primary" : " ghost"}`}
              aria-label={`Page ${entry}`}
              aria-current={entry === currentPage ? "page" : undefined}
              disabled={busy}
              onClick={() => go((entry - 1) * safeLimit)}
              style={{ minWidth: 30, padding: "4px 8px" }}
            >
              {entry}
            </button>
          )
        )}

        <button
          type="button"
          className="upow-btn sm"
          aria-label={`Next page of ${label}`}
          disabled={busy || !hasNext}
          onClick={() => go(safeOffset + safeLimit)}
        >
          Next
        </button>
        {hasExactTotal && totalPages !== null && (
          <button
            type="button"
            className="upow-btn sm"
            aria-label={`Last page of ${label}`}
            disabled={busy || !hasNext || currentPage >= totalPages}
            onClick={() => go((totalPages - 1) * safeLimit)}
          >
            Last
          </button>
        )}
      </div>
    </nav>
  );
}
