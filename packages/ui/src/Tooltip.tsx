import React, { useCallback, useEffect, useId, useRef, useState } from "react";
import { Info } from "./icons";

export function Tooltip({
  content,
  children,
  label,
}: {
  content: React.ReactNode;
  children?: React.ReactNode;
  label?: string;
}) {
  const id = useId();
  const anchorRef = useRef<HTMLSpanElement | null>(null);
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<{ left: number; top: number }>({ left: 12, top: 12 });

  const updatePos = useCallback(() => {
    const el = anchorRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    const estW = Math.min(280, window.innerWidth - 24);
    const left = Math.max(12, Math.min(rect.left + rect.width / 2 - estW / 2, window.innerWidth - estW - 12));
    const preferTop = rect.top > 110;
    const top = preferTop ? Math.max(12, rect.top - 8) : Math.min(window.innerHeight - 64, rect.bottom + 8);
    setCoords({ left, top });
  }, []);

  useEffect(() => {
    if (!open) return;
    updatePos();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("scroll", updatePos, true);
    window.addEventListener("resize", updatePos);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", updatePos, true);
      window.removeEventListener("resize", updatePos);
    };
  }, [open, updatePos]);

  return (
    <span
      ref={anchorRef}
      className="upow-tooltip-anchor"
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => setOpen(false)}
      onFocus={() => setOpen(true)}
      onBlur={() => setOpen(false)}
      aria-describedby={open ? id : undefined}
    >
      {children ?? (
        <button
          type="button"
          aria-label={label ?? "More information"}
          style={{
            display: "inline-flex",
            alignItems: "center",
            justifyContent: "center",
            background: "none",
            border: "none",
            padding: 2,
            color: "var(--muted)",
            cursor: "pointer",
          }}
        >
          <Info size={14} />
        </button>
      )}
      {open && (
        <span
          id={id}
          role="tooltip"
          className="upow-tooltip-bubble"
          style={{
            left: coords.left,
            top: coords.top,
            transform: coords.top > 110 ? "translateY(-100%)" : undefined,
          }}
        >
          {content}
        </span>
      )}
    </span>
  );
}
