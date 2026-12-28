<script lang="ts" module>
  export type MenuItem = { label: string; icon: string; run: () => void };
</script>

<script lang="ts">
  import { onMount } from "svelte";

  let { x, y, items, opener, dismiss }: {
    x: number;
    y: number;
    items: MenuItem[];
    opener: HTMLElement | null;
    dismiss: (restoreFocus?: boolean) => void;
  } = $props();

  let menu: HTMLDivElement;
  let controls: HTMLButtonElement[] = $state([]);
  let position = $state({ x: 0, y: 0 });

  onMount(() => {
    const edge = 8;
    position = {
      x: Math.max(edge, Math.min(x, window.innerWidth - menu.offsetWidth - edge)),
      y: Math.max(edge, Math.min(y, window.innerHeight - menu.offsetHeight - edge)),
    };
    controls[0]?.focus({ preventScroll: true });
  });

  function handleKeys(event: KeyboardEvent) {
    const index = controls.indexOf(document.activeElement as HTMLButtonElement);
    switch (event.key) {
      case "ArrowDown":
        controls[(index + 1) % controls.length]?.focus();
        break;
      case "ArrowUp":
        controls[(index - 1 + controls.length) % controls.length]?.focus();
        break;
      case "Home":
        controls[0]?.focus();
        break;
      case "End":
        controls.at(-1)?.focus();
        break;
      case "Escape":
        dismiss(true);
        break;
      case "Tab":
        dismiss(true);
        return;
      default:
        return;
    }
    event.preventDefault();
  }

  function choose(item: MenuItem) {
    dismiss(true);
    item.run();
  }
</script>

<svelte:window onpointerdown={(event) => {
  if (event.target instanceof Node && !menu.contains(event.target) && !opener?.contains(event.target)) dismiss();
}}
  onblur={() => dismiss()} onresize={() => dismiss(true)} />

<div class="context-menu" role="menu" aria-label="Page actions" tabindex="-1"
  bind:this={menu} style:left={position.x + "px"} style:top={position.y + "px"} onkeydown={handleKeys}>
  {#each items as item, index (item.label)}
    <button type="button" role="menuitem" tabindex="-1" bind:this={controls[index]} onclick={() => choose(item)}>
      <span class="context-icon" aria-hidden="true">{item.icon}</span>
      {item.label}
    </button>
  {/each}
</div>
