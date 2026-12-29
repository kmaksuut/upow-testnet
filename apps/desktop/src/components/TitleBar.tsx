import React, { useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Lock,
  Minus,
  Plus,
  Square,
  UpowMark,
  X,
} from "@upow/ui";
import type { WalletAccount } from "../lib/types";

const BASE_TITLE = "U-PoW Desktop";
const FULL_TITLE = "Universal Proof Of Work Desktop";
const SCRAMBLE_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

function useScrambleTitle(active: boolean, animationsEnabled: boolean) {
  const [text, setText] = useState(BASE_TITLE);
  const rafRef = useRef<number | null>(null);
  const prevActive = useRef(active);

  useEffect(() => {
    const target = active ? FULL_TITLE : BASE_TITLE;
    const reduced =
      !animationsEnabled ||
      (typeof window !== "undefined" &&
        window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);

    if (reduced) {
      setText(target);
      prevActive.current = active;
      return;
    }

    if (prevActive.current === active) return;
    prevActive.current = active;

    let frame = 0;
    const totalFrames = 14;
    const step = () => {
      frame += 1;
      const ratio = frame / totalFrames;
      const revealed = Math.floor(target.length * ratio);
      if (frame >= totalFrames) {
        setText(target);
        return;
      }
      let out = "";
      for (let i = 0; i < target.length; i++) {
        if (i < revealed || target[i] === " " || target[i] === "-") {
          out += target[i];
        } else {
          out += SCRAMBLE_CHARS[(i * 7 + frame * 13) % SCRAMBLE_CHARS.length];
        }
      }
      setText(out);
      rafRef.current = window.requestAnimationFrame(step);
    };
    rafRef.current = window.requestAnimationFrame(step);
    return () => {
      if (rafRef.current !== null) window.cancelAnimationFrame(rafRef.current);
    };
  }, [active, animationsEnabled]);

  return text;
}

export function TitleBar({
  accounts,
  activeAccountId,
  onSelectAccount,
  onReorderAccounts,
  onOpenCreateWallet,
  animationsEnabled,
  locked,
}: {
  accounts: WalletAccount[];
  activeAccountId: string;
  onSelectAccount: (id: string) => void;
  onReorderAccounts: (orderedIds: string[]) => void;
  onOpenCreateWallet: () => void;
  animationsEnabled: boolean;
  locked: boolean;
}) {
  const [titleHover, setTitleHover] = useState(false);
  const [dragId, setDragId] = useState<string | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const displayTitle = useScrambleTitle(titleHover, animationsEnabled);

  const appWin = () => {
    try {
      return getCurrentWindow();
    } catch {
      return null;
    }
  };

  const handleDrop = (targetId: string) => {
    if (!dragId || dragId === targetId) {
      setDragId(null);
      return;
    }
    const ids = accounts.map((a) => a.id);
    const from = ids.indexOf(dragId);
    const to = ids.indexOf(targetId);
    if (from === -1 || to === -1) return;
    ids.splice(from, 1);
    ids.splice(to, 0, dragId);
    onReorderAccounts(ids);
    setDragId(null);
  };

  const handleTabKeyDown = (e: React.KeyboardEvent, idx: number) => {
    if (e.altKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
      e.preventDefault();
      const targetIdx = e.key === "ArrowLeft" ? idx - 1 : idx + 1;
      if (targetIdx < 0 || targetIdx >= accounts.length) return;
      const ids = accounts.map((a) => a.id);
      const [moved] = ids.splice(idx, 1);
      ids.splice(targetIdx, 0, moved);
      onReorderAccounts(ids);
    }
  };

  const scrollTabs = (delta: number) => {
    scrollRef.current?.scrollBy({ left: delta, behavior: animationsEnabled ? "smooth" : "auto" });
  };

  return (
    <header className="titlebar">
      <button
        type="button"
        className="titlebar-brand"
        onMouseEnter={() => setTitleHover(true)}
        onMouseLeave={() => setTitleHover(false)}
        onFocus={() => setTitleHover(true)}
        onBlur={() => setTitleHover(false)}
        aria-label={FULL_TITLE}
      >
        <UpowMark size={18} />
        <span className="titlebar-brand-text">{displayTitle}</span>
        {locked && <Lock size={12} style={{ color: "var(--bad)" }} />}
      </button>

      {/* Draggable / Keyboard-reorderable Horizontal Wallet Tabs (DESK-05) */}
      <div className="wallet-tabs-wrap">
        {accounts.length > 3 && (
          <button
            type="button"
            className="titlebar-icon-btn"
            aria-label="Scroll wallet tabs left"
            onClick={() => scrollTabs(-120)}
          >
            <ChevronLeft size={14} />
          </button>
        )}
        <div
          ref={scrollRef}
          className="wallet-tabs-scroll"
          role="tablist"
          aria-label="Wallet tabs"
        >
          {accounts.map((a, idx) => (
            <button
              key={a.id}
              type="button"
              role="tab"
              aria-selected={a.id === activeAccountId}
              draggable
              className={`wallet-tab ${dragId === a.id ? "dragging" : ""}`}
              onDragStart={() => setDragId(a.id)}
              onDragEnd={() => setDragId(null)}
              onDragOver={(e) => e.preventDefault()}
              onDrop={() => handleDrop(a.id)}
              onKeyDown={(e) => handleTabKeyDown(e, idx)}
              onClick={() => onSelectAccount(a.id)}
            >
              <span className="wallet-tab-label">{a.label}</span>
            </button>
          ))}
        </div>
        {accounts.length > 3 && (
          <button
            type="button"
            className="titlebar-icon-btn"
            aria-label="Scroll wallet tabs right"
            onClick={() => scrollTabs(120)}
          >
            <ChevronRight size={14} />
          </button>
        )}
        <button
          type="button"
          className="titlebar-icon-btn"
          aria-label="All wallets menu"
          aria-expanded={menuOpen}
          onClick={() => setMenuOpen((v) => !v)}
        >
          <ChevronDown size={14} />
        </button>
        <button
          type="button"
          className="titlebar-icon-btn"
          aria-label="Create new wallet"
          onClick={onOpenCreateWallet}
        >
          <Plus size={14} />
        </button>
      </div>

      {menuOpen && (
        <div className="wallets-popover" role="menu">
          <div style={{ fontSize: 11, color: "var(--muted)", padding: "4px 8px", textTransform: "uppercase", letterSpacing: "0.04em" }}>
            Wallets ({accounts.length})
          </div>
          {accounts.map((a) => (
            <button
              key={a.id}
              type="button"
              role="menuitem"
              className="side-btn"
              style={{
                minHeight: 32,
                color: a.id === activeAccountId ? "var(--accent-strong)" : undefined,
              }}
              onClick={() => {
                onSelectAccount(a.id);
                setMenuOpen(false);
              }}
            >
              <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{a.label}</span>
            </button>
          ))}
          <button
            type="button"
            role="menuitem"
            className="side-btn"
            style={{ minHeight: 32, borderTop: "1px solid var(--line-subtle)", marginTop: 4 }}
            onClick={() => {
              setMenuOpen(false);
              onOpenCreateWallet();
            }}
          >
            <Plus size={14} />
            <span>New Wallet</span>
          </button>
        </div>
      )}

      {/* Free draggable region */}
      <div className="titlebar-drag" data-tauri-drag-region />

      {/* Window controls — zero tooltips (DESK-08) */}
      <div className="win-btns">
        <button type="button" className="win-btn" aria-label="Minimize" onClick={() => void appWin()?.minimize()}>
          <Minus size={14} />
        </button>
        <button type="button" className="win-btn" aria-label="Maximize" onClick={() => void appWin()?.toggleMaximize()}>
          <Square size={12} />
        </button>
        <button type="button" className="win-btn close" aria-label="Close" onClick={() => void appWin()?.close()}>
          <X size={15} />
        </button>
      </div>
    </header>
  );
}
