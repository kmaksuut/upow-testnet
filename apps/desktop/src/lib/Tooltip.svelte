<script lang="ts">
  import { onMount } from "svelte";
  import type { Snippet } from "svelte";
  import { on } from "svelte/events";

  let { text, align = "center", children }: {
    text: string;
    align?: "start" | "center" | "end";
    children: Snippet<[string]>;
  } = $props();

  const id = $props.id();
  let dismissed = $state(false);
  let anchor: HTMLSpanElement;

  onMount(() => {
    const reveal = () => { dismissed = false; };
    const release = [
      on(anchor, "pointerenter", reveal),
      on(anchor, "focusin", reveal),
      on(anchor, "pointerdown", () => { dismissed = true; }),
    ];
    return () => release.forEach((unsubscribe) => unsubscribe());
  });
</script>

<svelte:window onkeydown={(event) => { if (event.key === "Escape") dismissed = true; }} />

<span class="anchor" data-align={align} data-dismissed={dismissed} bind:this={anchor}>
  {@render children(id)}
  <span class="bubble" {id} role="tooltip">{text}</span>
</span>

<style>
  .anchor {
    position: relative;
    display: inline-flex;
    min-width: 0;
  }

  .bubble {
    position: absolute;
    z-index: 4;
    top: calc(100% + 7px);
    left: 50%;
    width: max-content;
    max-width: min(220px, calc(100vw - 24px));
    padding: 6px 9px;
    border: 1px solid #52434a;
    border-radius: 7px;
    background: #26222a;
    box-shadow: 0 5px 18px #0005;
    color: var(--text);
    font: 12px/1.4 "Segoe UI Variable", "Segoe UI", system-ui, sans-serif;
    white-space: normal;
    visibility: hidden;
    opacity: 0;
    translate: -50% -3px;
    pointer-events: none;
    transition: opacity 100ms ease, translate 100ms ease;
  }

  .bubble::before { content: ""; position: absolute; inset: -8px 0 100%; }
  .anchor[data-align="start"] .bubble { left: 0; translate: 0 -3px; }
  .anchor[data-align="end"] .bubble { left: auto; right: 2px; translate: 0 -3px; }

  .anchor[data-dismissed="false"]:is(:hover, :has(:focus-visible)) { z-index: 4; }
  .anchor[data-dismissed="false"]:is(:hover, :has(:focus-visible)) .bubble {
    visibility: visible;
    opacity: 1;
    pointer-events: auto;
    translate: -50% 0;
    transition-delay: 320ms;
  }

  .anchor[data-dismissed="false"][data-align]:not([data-align="center"]):is(:hover, :has(:focus-visible)) .bubble {
    translate: 0 0;
  }

  @media (prefers-reduced-motion: reduce) {
    .bubble { transition-property: opacity; transition-duration: 0ms; }
  }
</style>
