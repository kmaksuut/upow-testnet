<script lang="ts">
  import { onMount } from "svelte";
  import { isTauri } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import Tooltip from "./Tooltip.svelte";

  let { onError }: { onError: () => void } = $props();
  const nativeWindow = isTauri() ? getCurrentWindow() : null;
  let maximized = $state(false);
  const maximizeLabel = $derived(maximized ? "Restore window" : "Maximize");

  async function syncMaximized() {
    if (nativeWindow) maximized = await nativeWindow.isMaximized();
  }

  onMount(() => {
    if (!nativeWindow) return;
    let stopListening: (() => void) | undefined;
    let mounted = true;
    void syncMaximized().catch(() => undefined);
    void nativeWindow.onResized(() => {
      void syncMaximized().catch(() => undefined);
    }).then((unlisten) => {
      if (mounted) stopListening = unlisten;
      else unlisten();
    }).catch(() => undefined);

    return () => {
      mounted = false;
      stopListening?.();
    };
  });

  async function runWindowAction(action: "minimize" | "toggleMaximize" | "close") {
    if (!nativeWindow) return;
    try {
      await nativeWindow[action]();
      if (action === "toggleMaximize") await syncMaximized();
    } catch {
      onError();
    }
  }
</script>

<header class="titlebar" aria-label="Window title">
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="titlebar-drag"
    data-tauri-drag-region
    ondblclick={() => void runWindowAction("toggleMaximize")}
  >
    <span class="titlebar-brand">U-PoW Node Studio</span>
  </div>
  <div class="caption-actions" role="group" aria-label="Window controls">
    <Tooltip text="Minimize window" align="end">
      {#snippet children(id)}
        <button class="caption-button" type="button" aria-label="Minimize" aria-describedby={id} onclick={() => runWindowAction("minimize")}>
          <span class="caption-icon minimize" aria-hidden="true"></span>
        </button>
      {/snippet}
    </Tooltip>
    <Tooltip text={maximizeLabel} align="end">
      {#snippet children(id)}
        <button class="caption-button" type="button" aria-label={maximizeLabel} aria-describedby={id} onclick={() => runWindowAction("toggleMaximize")}>
          <span class={["caption-icon", maximized ? "restore" : "maximize"]} aria-hidden="true"></span>
        </button>
      {/snippet}
    </Tooltip>
    <Tooltip text="Close window" align="end">
      {#snippet children(id)}
        <button class="caption-button close" type="button" aria-label="Close" aria-describedby={id} onclick={() => runWindowAction("close")}>
          <span class="caption-icon dismiss" aria-hidden="true"></span>
        </button>
      {/snippet}
    </Tooltip>
  </div>
</header>
