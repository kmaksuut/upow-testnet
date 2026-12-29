/**
 * Short (~280ms) bidirectional numeric animation helper.
 * Smoothly animates both increases and reorg decreases from the currently displayed value.
 * Instantly snaps on initial load, context switch, identical value, or `prefers-reduced-motion: reduce`.
 * Never used on hashes, addresses, clipboard values, inputs, or screen-reader announcements.
 */
export interface CountUpState {
  value: number;
  initialized: boolean;
  key: string;
}

export function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    Boolean(window.matchMedia?.("(prefers-reduced-motion: reduce)").matches)
  );
}

export function animatePositiveIncrement(
  state: CountUpState,
  nextValue: number,
  contextKey: string,
  onFrame: (val: number) => void,
  durationMs = 280,
): () => void {
  const sameContext = state.initialized && state.key === contextKey;
  const from = state.value;
  state.key = contextKey;

  if (!Number.isFinite(nextValue)) {
    state.initialized = false;
    state.value = 0;
    return () => undefined;
  }

  // Snap immediately on first render, context switch, unchanged value, or reduced motion.
  if (!sameContext || nextValue === from || prefersReducedMotion()) {
    state.initialized = true;
    state.value = nextValue;
    onFrame(nextValue);
    return () => undefined;
  }

  const start = performance.now();
  let raf = 0;
  let cancelled = false;

  const step = (now: number) => {
    if (cancelled) return;
    const t = Math.min(1, (now - start) / durationMs);
    const eased = 1 - Math.pow(1 - t, 3);
    const current = from + (nextValue - from) * eased;
    state.value = current;
    onFrame(current);
    if (t < 1) {
      raf = requestAnimationFrame(step);
    } else {
      state.value = nextValue;
      onFrame(nextValue);
    }
  };

  raf = requestAnimationFrame(step);
  return () => {
    cancelled = true;
    if (raf) cancelAnimationFrame(raf);
  };
}
