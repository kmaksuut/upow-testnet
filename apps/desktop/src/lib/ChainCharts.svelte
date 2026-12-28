<script lang="ts">
  import type { RecentBlockSummaryDto } from "./types";

  let {
    blocks,
    mempoolTotal,
    mempoolAvailable,
    heightSamples,
    sourceLabel,
  }: {
    blocks: RecentBlockSummaryDto[];
    mempoolTotal: number | null;
    mempoolAvailable: boolean;
    heightSamples: { height: number; arrivedAtMs: number }[];
    sourceLabel: string;
  } = $props();

  const PROTOCOL_TARGET_SECS = 120;

  const orderedBlocks = $derived([...blocks].sort((a, b) => a.height - b.height));

  // Header timestamp deltas between consecutive recent blocks (distinct from arrival interval & 120s target).
  const headerDeltas = $derived.by(() => {
    const out: { height: number; deltaSec: number }[] = [];
    for (let i = 1; i < orderedBlocks.length; i++) {
      const prev = orderedBlocks[i - 1];
      const cur = orderedBlocks[i];
      if (cur.height === prev.height + 1) {
        out.push({ height: cur.height, deltaSec: cur.timestamp - prev.timestamp });
      }
    }
    return out;
  });

  // Node observed arrival intervals from live polling (distinct from block header timestamps).
  const arrivalDeltas = $derived.by(() => {
    const out: { height: number; sec: number }[] = [];
    for (let i = 1; i < heightSamples.length; i++) {
      const prev = heightSamples[i - 1];
      const cur = heightSamples[i];
      if (cur.height > prev.height) {
        const dt = (cur.arrivedAtMs - prev.arrivedAtMs) / 1000;
        if (dt > 0) out.push({ height: cur.height, sec: Math.round(dt * 10) / 10 });
      }
    }
    return out;
  });

  const windowLabel = $derived.by(() => {
    if (orderedBlocks.length < 2) return "Not enough samples";
    const t0 = new Date(orderedBlocks[0].timestamp * 1000).toISOString().slice(11, 19);
    const t1 = new Date(orderedBlocks[orderedBlocks.length - 1].timestamp * 1000).toISOString().slice(11, 19);
    return `#${orderedBlocks[0].height}–#${orderedBlocks[orderedBlocks.length - 1].height} · ${t0}–${t1} UTC`;
  });

  const maxInterval = $derived(
    Math.max(PROTOCOL_TARGET_SECS, 10, ...headerDeltas.map((d) => Math.max(0, d.deltaSec))),
  );
  const maxTx = $derived(Math.max(1, ...orderedBlocks.map((b) => b.tx_count)));
  const minHeight = $derived(orderedBlocks.length ? orderedBlocks[0].height : 0);
  const maxHeight = $derived(orderedBlocks.length ? orderedBlocks[orderedBlocks.length - 1].height : 1);
  const heightSpan = $derived(Math.max(1, maxHeight - minHeight));

  const intervalBars = $derived.by(() => {
    const n = Math.max(1, headerDeltas.length);
    const bw = Math.max(4, 240 / n - 2);
    return headerDeltas.map((d, i) => {
      const bh = Math.max(2, (Math.max(0, d.deltaSec) / maxInterval) * 56);
      return {
        x: ((i / n) * 252 + 4).toFixed(1),
        y: (62 - bh).toFixed(1),
        w: bw.toFixed(1),
        h: bh.toFixed(1),
        fill: d.deltaSec < 0 ? "var(--negative)" : "var(--green)",
        title: `#${d.height}: header Δ ${d.deltaSec} s (120 s target)`,
      };
    });
  });

  const txBars = $derived.by(() => {
    const n = Math.max(1, orderedBlocks.length);
    const bw = Math.max(4, 240 / n - 2);
    return orderedBlocks.map((b, i) => {
      const bh = Math.max(2, (b.tx_count / maxTx) * 56);
      return {
        x: ((i / n) * 252 + 4).toFixed(1),
        y: (62 - bh).toFixed(1),
        w: bw.toFixed(1),
        h: bh.toFixed(1),
        title: `#${b.height}: ${b.tx_count} transactions`,
      };
    });
  });

  const heightPolyline = $derived.by(() => {
    if (orderedBlocks.length < 2) return "";
    const w = 260;
    const h = 62;
    return orderedBlocks
      .map((b, i) => {
        const x = (i / (orderedBlocks.length - 1)) * w;
        const y = h - ((b.height - minHeight) / heightSpan) * (h - 8) - 4;
        return `${x.toFixed(1)},${y.toFixed(1)}`;
      })
      .join(" ");
  });
</script>

<section class="panel charts-panel" aria-label="Chain charts">
  <div class="section-head">
    <h2>Chain and timing charts</h2>
    <span class="chart-meta">
      {sourceLabel} · n={orderedBlocks.length} · {windowLabel}
    </span>
  </div>
  <p class="support chart-disclaimer">
    Protocol target (<strong>120 s</strong>), header time differences and observed arrival intervals are separate series.
    Miner session H/s and the network estimate in Explorer are separate metrics.
  </p>

  <div class="charts-grid">
    <div class="chart-card">
      <div class="chart-card-head">
        <strong>Active height</strong>
        <span>n={orderedBlocks.length}</span>
      </div>
      {#if orderedBlocks.length >= 2}
        <svg viewBox="0 0 260 66" class="inline-chart" role="img" aria-label={`Active height from #${minHeight} to #${maxHeight}`}>
          <polyline fill="none" stroke="var(--accent)" stroke-width="2" points={heightPolyline} />
        </svg>
        <div class="chart-foot"><span>#{minHeight}</span><span>#{maxHeight}</span></div>
      {:else}
        <p class="chart-empty">At least two blocks are required (n={orderedBlocks.length}).</p>
      {/if}
    </div>

    <div class="chart-card">
      <div class="chart-card-head">
        <strong>Block interval (header / target)</strong>
        <span>n={headerDeltas.length}</span>
      </div>
      {#if headerDeltas.length >= 1}
        <svg viewBox="0 0 260 66" class="inline-chart" role="img" aria-label={`Last ${headerDeltas.length} consecutive header intervals, protocol target 120 seconds`}>
          <!-- Protocol target reference line (120 s) -->
          <line
            x1="0"
            x2="260"
            y1={(62 - (PROTOCOL_TARGET_SECS / maxInterval) * 56).toFixed(1)}
            y2={(62 - (PROTOCOL_TARGET_SECS / maxInterval) * 56).toFixed(1)}
            stroke="var(--warning)"
            stroke-dasharray="4 3"
            stroke-width="1"
          />
          {#each intervalBars as bar}
            <rect x={bar.x} y={bar.y} width={bar.w} height={bar.h} rx="1.5" fill={bar.fill}>
              <title>{bar.title}</title>
            </rect>
          {/each}
        </svg>
        <div class="chart-foot">
          <span>Target: 120 s (dashed yellow)</span>
          <span>
            Observed: {arrivalDeltas.length ? `${arrivalDeltas[arrivalDeltas.length - 1].sec} s` : "waiting"}
          </span>
        </div>
      {:else}
        <p class="chart-empty">At least two blocks are needed to compare timestamps.</p>
      {/if}
    </div>

    <div class="chart-card">
      <div class="chart-card-head">
        <strong>Transactions per block</strong>
        <span>n={orderedBlocks.length}</span>
      </div>
      {#if orderedBlocks.length >= 2}
        <svg viewBox="0 0 260 66" class="inline-chart" role="img" aria-label={`Transactions per block, peak ${maxTx}`}>
          {#each txBars as bar}
            <rect x={bar.x} y={bar.y} width={bar.w} height={bar.h} rx="1.5" fill="var(--accent-bright)">
              <title>{bar.title}</title>
            </rect>
          {/each}
        </svg>
        <div class="chart-foot"><span>Minimum: 1 (coinbase)</span><span>Peak: {maxTx}</span></div>
      {:else}
        <p class="chart-empty">Insufficient samples (n={orderedBlocks.length}).</p>
      {/if}
    </div>

    <div class="chart-card">
      <div class="chart-card-head">
        <strong>Mempool (0 confirmations)</strong>
        <span>{mempoolAvailable ? "live" : "no data"}</span>
      </div>
      {#if mempoolAvailable}
        <p class="chart-big-num">{mempoolTotal ?? 0}</p>
        <div class="chart-foot"><span>{mempoolTotal === 0 ? "Mempool empty" : "Pending transactions"}</span><span>UTC</span></div>
      {:else}
        <p class="chart-empty">Node mempool unavailable. The number of pending transactions is unknown.</p>
      {/if}
    </div>
  </div>

  <!-- Accessible tabular fallback for screen readers & keyboard users -->
  <table class="sr-only">
    <caption>Latest block summary ({windowLabel})</caption>
    <thead><tr><th>Height</th><th>Header time (UTC)</th><th>Transaction</th><th>Reward (atomic units)</th></tr></thead>
    <tbody>
      {#each orderedBlocks as b}
        <tr>
          <td>{b.height}</td>
          <td>{new Date(b.timestamp * 1000).toISOString()}</td>
          <td>{b.tx_count}</td>
          <td>{b.reward_atomic}</td>
        </tr>
      {/each}
    </tbody>
  </table>
</section>
