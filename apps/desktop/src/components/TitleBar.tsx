import React, { useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Lock, Minus, Square, UpowMark, X } from "@upow/ui";

const SHORT_NAME = "U-PoW";
const FULL_NAME = "Universal Proof of Work";
const DECRYPT_GLYPHS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789#/%+";

interface MorphChar {
  ch: string;
  state: "resolved" | "expanded" | "scrambling";
}

function randomGlyph(): string {
  return DECRYPT_GLYPHS[Math.floor(Math.random() * DECRYPT_GLYPHS.length)];
}

export function TitleBar({
  animationsEnabled,
  locked,
}: {
  animationsEnabled: boolean;
  locked: boolean;
}) {
  const [chars, setChars] = useState<MorphChar[]>([{ ch: SHORT_NAME, state: "resolved" }]);
  const [isExpanded, setIsExpanded] = useState(false);
  const timerRef = useRef<number | null>(null);
  const displayLenRef = useRef<number>(SHORT_NAME.length);

  const cancelTimer = () => {
    if (timerRef.current !== null) {
      window.clearInterval(timerRef.current);
      timerRef.current = null;
    }
  };

  useEffect(() => () => cancelTimer(), []);

  const prefersReduced = () =>
    !animationsEnabled ||
    (typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);

  const morphExpand = () => {
    cancelTimer();
    if (prefersReduced()) {
      setIsExpanded(true);
      displayLenRef.current = FULL_NAME.length;
      setChars([{ ch: FULL_NAME, state: "expanded" }]);
      return;
    }

    const startLen = displayLenRef.current;
    const targetLen = FULL_NAME.length;
    if (startLen >= targetLen) {
      setIsExpanded(true);
      displayLenRef.current = targetLen;
      setChars([{ ch: FULL_NAME, state: "expanded" }]);
      return;
    }

    const spanRatio = (targetLen - startLen) / (FULL_NAME.length - SHORT_NAME.length);
    const totalFrames = Math.max(6, Math.round(spanRatio * 22));
    let frame = 0;
    setIsExpanded(true);

    timerRef.current = window.setInterval(() => {
      frame += 1;
      const p = Math.min(1, frame / totalFrames);
      const displayLen = Math.round(startLen + (targetLen - startLen) * p);
      const resolvedCount = Math.floor(Math.max(0, (p - 0.14) / 0.86) * targetLen);
      displayLenRef.current = displayLen;

      if (p >= 1) {
        cancelTimer();
        displayLenRef.current = targetLen;
        setChars([{ ch: FULL_NAME, state: "expanded" }]);
        return;
      }

      const next: MorphChar[] = [];
      for (let i = 0; i < displayLen; i += 1) {
        const targetChar = FULL_NAME[i];
        if (i < resolvedCount) {
          next.push({ ch: targetChar === " " ? "\u00A0" : targetChar, state: "expanded" });
        } else if (targetChar === " ") {
          next.push({ ch: "\u00A0", state: "expanded" });
        } else {
          next.push({ ch: randomGlyph(), state: "scrambling" });
        }
      }
      setChars(next);
    }, 26);
  };

  const morphShrink = () => {
    cancelTimer();
    if (prefersReduced()) {
      setIsExpanded(false);
      displayLenRef.current = SHORT_NAME.length;
      setChars([{ ch: SHORT_NAME, state: "resolved" }]);
      return;
    }

    const startLen = displayLenRef.current;
    const targetLen = SHORT_NAME.length;
    if (startLen <= targetLen) {
      setIsExpanded(false);
      displayLenRef.current = targetLen;
      setChars([{ ch: SHORT_NAME, state: "resolved" }]);
      return;
    }

    const spanRatio = (startLen - targetLen) / (FULL_NAME.length - SHORT_NAME.length);
    const totalFrames = Math.max(6, Math.round(spanRatio * 22));
    let frame = 0;

    timerRef.current = window.setInterval(() => {
      frame += 1;
      const p = Math.min(1, frame / totalFrames);
      const displayLen = Math.max(targetLen, Math.round(startLen + (targetLen - startLen) * p));
      displayLenRef.current = displayLen;

      if (p >= 1) {
        cancelTimer();
        displayLenRef.current = targetLen;
        setIsExpanded(false);
        setChars([{ ch: SHORT_NAME, state: "resolved" }]);
        return;
      }

      const next: MorphChar[] = [];
      if (p < 0.72) {
        const waveStart = Math.max(0, displayLen - 6);
        for (let i = 0; i < displayLen; i += 1) {
          const fullChar = FULL_NAME[i];
          if (i < waveStart) {
            next.push({ ch: fullChar === " " ? "\u00A0" : fullChar, state: "expanded" });
          } else if (fullChar === " ") {
            next.push({ ch: "\u00A0", state: "expanded" });
          } else {
            next.push({ ch: randomGlyph(), state: "scrambling" });
          }
        }
      } else {
        const closeProg = (p - 0.72) / 0.28;
        const resolvedShort = Math.floor(closeProg * targetLen);
        for (let i = 0; i < displayLen; i += 1) {
          if (i < resolvedShort) {
            next.push({ ch: SHORT_NAME[i], state: "resolved" });
          } else {
            next.push({ ch: randomGlyph(), state: "scrambling" });
          }
        }
      }
      setChars(next);
    }, 26);
  };

  const handleToggleTitle = () => {
    if (isExpanded) {
      morphShrink();
    } else {
      morphExpand();
    }
  };

  const appWin = () => {
    try {
      return getCurrentWindow();
    } catch {
      return null;
    }
  };

  return (
    <header className="titlebar">
      <button
        type="button"
        className={`titlebar-brand morph-slot${isExpanded ? " is-expanded" : ""}`}
        onClick={handleToggleTitle}
        aria-expanded={isExpanded}
        aria-label={isExpanded ? "Collapse U-PoW title" : "Expand Universal Proof of Work title"}
      >
        <UpowMark size={18} />
        <span className="morph-slot-inner titlebar-brand-text">
          {chars.map((item, idx) => (
            <span
              key={idx}
              className={`morph-ch ${
                item.state === "scrambling"
                  ? "is-scrambling"
                  : item.state === "expanded"
                    ? "is-expanded-text"
                    : "is-resolved"
              }`}
            >
              {item.ch}
            </span>
          ))}
        </span>
        {locked && <Lock size={12} style={{ color: "var(--bad)" }} />}
      </button>

      {/* Free draggable region */}
      <div className="titlebar-drag" data-tauri-drag-region />

      {/* Window controls */}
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
