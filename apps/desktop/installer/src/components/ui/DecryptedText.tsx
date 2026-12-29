import { useEffect, useRef, useState } from 'react';
import type { FC } from 'react';

const SHORT_NAME = 'U-PoW';
const FULL_NAME = 'Universal Proof of Work';
const DECRYPT_GLYPHS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789#/%+';

interface MorphChar {
  ch: string;
  state: 'resolved' | 'expanded' | 'scrambling';
}

function randomGlyph(): string {
  return DECRYPT_GLYPHS[Math.floor(Math.random() * DECRYPT_GLYPHS.length)];
}

function staticShort(): MorphChar[] {
  return [{ ch: SHORT_NAME, state: 'resolved' }];
}

function staticFull(): MorphChar[] {
  return [{ ch: FULL_NAME, state: 'expanded' }];
}

export const DecryptedText: FC = () => {
  const [chars, setChars] = useState<MorphChar[]>(staticShort);
  const [isExpanded, setIsExpanded] = useState(false);
  const timerRef = useRef<number | null>(null);
  const displayLenRef = useRef<number>(SHORT_NAME.length);

  const cancelTimer = () => {
    if (timerRef.current !== null) {
      window.clearInterval(timerRef.current);
      timerRef.current = null;
    }
  };

  useEffect(() => {
    return () => cancelTimer();
  }, []);

  const morphExpand = () => {
    cancelTimer();
    const startLen = displayLenRef.current;
    const targetLen = FULL_NAME.length;

    if (startLen >= targetLen) {
      setIsExpanded(true);
      setChars(staticFull());
      displayLenRef.current = targetLen;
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
        setChars(staticFull());
        return;
      }

      const next: MorphChar[] = [];
      for (let i = 0; i < displayLen; i += 1) {
        const targetChar = FULL_NAME[i];
        if (i < resolvedCount) {
          next.push({ ch: targetChar === ' ' ? '\u00A0' : targetChar, state: 'expanded' });
        } else if (targetChar === ' ') {
          next.push({ ch: '\u00A0', state: 'expanded' });
        } else {
          next.push({ ch: randomGlyph(), state: 'scrambling' });
        }
      }
      setChars(next);
    }, 26);
  };

  const morphShrink = () => {
    cancelTimer();
    const startLen = displayLenRef.current;
    const targetLen = SHORT_NAME.length;

    if (startLen <= targetLen) {
      setIsExpanded(false);
      setChars(staticShort());
      displayLenRef.current = targetLen;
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
        setChars(staticShort());
        return;
      }

      const next: MorphChar[] = [];
      if (p < 0.72) {
        const waveStart = Math.max(0, displayLen - 6);
        for (let i = 0; i < displayLen; i += 1) {
          const fullChar = FULL_NAME[i];
          if (i < waveStart) {
            next.push({ ch: fullChar === ' ' ? '\u00A0' : fullChar, state: 'expanded' });
          } else if (fullChar === ' ') {
            next.push({ ch: '\u00A0', state: 'expanded' });
          } else {
            next.push({ ch: randomGlyph(), state: 'scrambling' });
          }
        }
      } else {
        const closeProg = (p - 0.72) / 0.28;
        const resolvedShort = Math.floor(closeProg * targetLen);
        for (let i = 0; i < displayLen; i += 1) {
          if (i < resolvedShort) {
            next.push({ ch: SHORT_NAME[i], state: 'resolved' });
          } else {
            next.push({ ch: randomGlyph(), state: 'scrambling' });
          }
        }
      }
      setChars(next);
    }, 26);
  };

  return (
    <div
      className={`morph-slot${isExpanded ? ' is-expanded' : ''}`}
      tabIndex={0}
      role="text"
      aria-label={FULL_NAME}
      onMouseEnter={morphExpand}
      onMouseLeave={morphShrink}
      onFocus={morphExpand}
      onBlur={morphShrink}
    >
      <span className="morph-slot-inner">
        {chars.map((item, idx) => (
          <span
            key={idx}
            className={`morph-ch ${
              item.state === 'scrambling'
                ? 'is-scrambling'
                : item.state === 'expanded'
                  ? 'is-expanded-text'
                  : 'is-resolved'
            }`}
          >
            {item.ch}
          </span>
        ))}
      </span>
    </div>
  );
};
