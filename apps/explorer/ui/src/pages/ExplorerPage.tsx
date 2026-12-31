import React, { useCallback, useEffect, useMemo, useState } from "react";
import {
  APP_VERSION,
  CHAIN_ID,
  GENESIS_ID,
  NETWORK_NAME,
  TARGET_BLOCK_SECONDS,
  formatAtomic,
  formatBytes,
  formatHashrateAuto,
} from "@upow/network-model";
import {
  BlockSizeChart,
  Copy,
  Download,
  HalvingScheduleChart,
  MetricCard,
  Search,
  StatusBadge,
  type ToastTone,
} from "@upow/ui";
import type {
  AddressesRankingResponse,
  ChartsResponse,
  DashboardResponse,
  MempoolResponse,
  StatusResponse,
  SupplyResponse,
} from "../types";
import {
  downloadCsv,
  downloadJson,
  formatBlockAge,
  formatTimestamp,
  plural,
  shortId,
  type ExplorerTab,
} from "../routes";

interface ExplorerPageProps {
  tab: ExplorerTab;
  entityKind?: "block" | "tx" | "address";
  entityId?: string;
  dash: DashboardResponse | null;
  statusData: StatusResponse | null;
  lastDashOkAt: number | null;
  onNavigate: (path: string) => void;
  onToast: (tone: ToastTone, msg: string) => void;
}

const EXPLORER_SECTIONS: Array<{ id: ExplorerTab; label: string; href: string }> = [
  { id: "overview", label: "Overview", href: "/explorer" },
  { id: "blocks", label: "Blocks", href: "/explorer/blocks" },
  { id: "transactions", label: "Transactions", href: "/explorer/transactions" },
  { id: "addresses", label: "Addresses", href: "/explorer/addresses" },
  { id: "mempool", label: "Mempool", href: "/explorer/mempool" },
  { id: "supply", label: "Supply", href: "/explorer/supply" },
  { id: "status", label: "Network Status", href: "/explorer/status" },
  { id: "charts", label: "Charts", href: "/explorer/charts" },
];

function formatExactBytes(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n)) return "Unavailable";
  return `${formatBytes(n)} (${n.toLocaleString("en-US")} B)`;
}

function txRoleLabel(kind: string): string {
  if (kind === "input_address") return "Return to source";
  if (kind === "recipient") return "External recipient";
  if (kind === "reward") return "Block reward payout";
  if (kind === "unclassified") return "Unclassified (incomplete inputs)";
  return kind;
}

function classifyEntity(record: Record<string, unknown>): "block" | "tx" | "address" | "other" {
  const t = String(record.type ?? "");
  if (t === "block") return "block";
  if (t === "transaction" || t === "pending_transaction") return "tx";
  if (t === "address") return "address";
  return "other";
}

function sumBigIntStrings(values: Array<string | null | undefined>): string {
  let total = 0n;
  for (const v of values) {
    if (v && /^-?\d+$/.test(v)) total += BigInt(v);
  }
  return total.toString();
}

export default function ExplorerPage({
  tab,
  entityKind,
  entityId,
  dash,
  statusData,
  lastDashOkAt,
  onNavigate,
  onToast,
}: ExplorerPageProps) {
  const [timeMode, setTimeMode] = useState<"utc" | "relative">("utc");
  const [searchQ, setSearchQ] = useState(entityId || "");
  const [searchFilter, setSearchFilter] = useState<"all" | "block" | "tx" | "address">("all");
  const [searchRes, setSearchRes] = useState<Record<string, unknown> | null>(null);
  const [searchErr, setSearchErr] = useState("");
  const [searchLoading, setSearchLoading] = useState(false);

  // Addresses state
  const [addrTab, setAddrTab] = useState<"balances" | "blocks" | "transfers">("balances");
  const [addrWindow, setAddrWindow] = useState<"24h" | "7d" | "30d" | "all">("all");
  const [addrSort, setAddrSort] = useState<string>("balance");
  const [addrDir, setAddrDir] = useState<"asc" | "desc">("desc");
  const [addrFilter, setAddrFilter] = useState("");
  const [addrOffset, setAddrOffset] = useState(0);
  const [addrPage, setAddrPage] = useState<AddressesRankingResponse | null>(null);
  const [addrErr, setAddrErr] = useState("");

  // Mempool state
  const [mempoolData, setMempoolData] = useState<MempoolResponse | null>(null);
  const [mempoolUpdatedAt, setMempoolUpdatedAt] = useState<number | null>(null);
  const [mempoolLoading, setMempoolLoading] = useState(false);
  const [mempoolErr, setMempoolErr] = useState("");
  const [mempoolFilter, setMempoolFilter] = useState("");

  // Supply & Charts state
  const [supplyData, setSupplyData] = useState<SupplyResponse | null>(null);
  const [supplyErr, setSupplyErr] = useState("");
  const [chartsData, setChartsData] = useState<ChartsResponse | null>(null);
  const [chartsErr, setChartsErr] = useState("");

  // Expanded address lists in tx view
  const [showAllSenders, setShowAllSenders] = useState(false);
  const [showAllRecipients, setShowAllRecipients] = useState(false);

  const copyText = useCallback(
    (text: string, label = "Copied") => {
      void navigator.clipboard?.writeText(text).then(() => onToast("ok", `${label} to clipboard`));
    },
    [onToast]
  );

  const runSearch = useCallback(async (queryText: string) => {
    const clean = queryText.trim();
    if (!clean) return;
    setSearchLoading(true);
    setSearchErr("");
    setSearchRes(null);
    setShowAllSenders(false);
    setShowAllRecipients(false);
    try {
      const r = await fetch(`/api/search?q=${encodeURIComponent(clean)}`, { cache: "no-store" });
      const data = (await r.json()) as Record<string, unknown>;
      if (!r.ok) {
        setSearchErr(String(data.error || `No matching record found (HTTP ${r.status}).`));
        return;
      }
      setSearchRes(data);
    } catch (e) {
      setSearchErr(`Search failed: ${String(e)}`);
    } finally {
      setSearchLoading(false);
    }
  }, []);

  useEffect(() => {
    if (tab === "detail" && entityId) {
      setSearchQ(entityId);
      void runSearch(entityId);
    } else if (tab !== "detail") {
      setSearchRes(null);
      setSearchErr("");
    }
  }, [tab, entityId, runSearch]);

  const openEntity = useCallback(
    (ref: string, hint?: "block" | "tx" | "address") => {
      const clean = ref.trim();
      if (!clean) return;
      if (hint === "block" || (/^\d+$/.test(clean) && clean.length <= 15)) {
        onNavigate(`/explorer/block/${encodeURIComponent(clean)}`);
      } else if (hint === "address" || clean.toLowerCase().startsWith("ut21")) {
        onNavigate(`/explorer/address/${encodeURIComponent(clean.toLowerCase())}`);
      } else if (hint === "tx") {
        onNavigate(`/explorer/tx/${encodeURIComponent(clean.toLowerCase())}`);
      } else {
        onNavigate(`/explorer?q=${encodeURIComponent(clean)}`);
      }
    },
    [onNavigate]
  );

  const handleSearchSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const clean = searchQ.trim();
    if (!clean) {
      setSearchErr("Enter a block height, 96-character ID, or ut21 address.");
      return;
    }
    openEntity(clean, searchFilter === "all" ? undefined : searchFilter);
  };

  // Wired searchFilter check on loaded search result
  const filterMismatchMsg = useMemo(() => {
    if (!searchRes || searchFilter === "all") return "";
    const kind = classifyEntity(searchRes);
    if (kind !== searchFilter) {
      return `Result is a ${kind} record, which is hidden by the "${searchFilter}" filter.`;
    }
    return "";
  }, [searchRes, searchFilter]);

  // Addresses loader
  const loadAddresses = useCallback(async () => {
    setAddrErr("");
    try {
      const qs = new URLSearchParams({
        tab: addrTab,
        window: addrWindow,
        sort: addrSort,
        dir: addrDir,
        offset: String(addrOffset),
        limit: "25",
      });
      if (addrFilter.trim()) qs.set("q", addrFilter.trim());
      const r = await fetch(`/api/addresses?${qs.toString()}`, { cache: "no-store" });
      const data = (await r.json()) as AddressesRankingResponse & { error?: string };
      if (!r.ok) {
        setAddrErr(data.error || `HTTP ${r.status}`);
        return;
      }
      setAddrPage(data);
    } catch (e) {
      setAddrErr(String(e));
    }
  }, [addrTab, addrWindow, addrSort, addrDir, addrOffset, addrFilter]);

  useEffect(() => {
    if (tab === "addresses") void loadAddresses();
  }, [tab, loadAddresses]);

  // Mempool loader with bounded polling refresh
  const loadMempool = useCallback(async () => {
    setMempoolLoading(true);
    setMempoolErr("");
    try {
      const r = await fetch("/api/mempool", { cache: "no-store" });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const d = (await r.json()) as MempoolResponse;
      setMempoolData(d);
      setMempoolUpdatedAt(Math.floor(Date.now() / 1000));
    } catch (e) {
      setMempoolErr(String(e));
    } finally {
      setMempoolLoading(false);
    }
  }, []);

  useEffect(() => {
    if (tab !== "mempool") return;
    void loadMempool();
    const id = window.setInterval(() => {
      if (!document.hidden) void loadMempool();
    }, 10_000);
    return () => window.clearInterval(id);
  }, [tab, loadMempool, dash?.active?.height]);

  // Supply loader
  useEffect(() => {
    if (tab !== "supply") return;
    setSupplyErr("");
    fetch("/api/supply", { cache: "no-store" })
      .then(async (r) => {
        if (!r.ok) throw new Error(`HTTP ${r.status}`);
        return (await r.json()) as SupplyResponse;
      })
      .then(setSupplyData)
      .catch((e) => setSupplyErr(String(e)));
  }, [tab, dash?.active?.height]);

  // Charts loader
  useEffect(() => {
    if (tab !== "charts") return;
    setChartsErr("");
    fetch("/api/charts", { cache: "no-store" })
      .then(async (r) => {
        if (!r.ok) throw new Error(`HTTP ${r.status}`);
        return (await r.json()) as ChartsResponse;
      })
      .then(setChartsData)
      .catch((e) => setChartsErr(String(e)));
  }, [tab, dash?.active?.height]);

  const filteredMempoolRows = useMemo(() => {
    const rows = mempoolData?.rows ?? [];
    const fq = mempoolFilter.trim().toLowerCase();
    if (!fq) return rows;
    return rows.filter((r) => String(r.txid ?? "").toLowerCase().includes(fq));
  }, [mempoolData, mempoolFilter]);

  const blockChartPoints = useMemo(() => {
    if (chartsData?.series?.length) {
      return chartsData.series.map((p) => ({
        height: p.height,
        bytes: p.bytes,
        txCount: p.tx_count,
        timestamp: p.time,
        utilizationPct: p.utilization_pct,
      }));
    }
    return (dash?.blocks ?? []).map((b) => ({
      height: b.height,
      bytes: b.bytes,
      txCount: b.tx_count,
      timestamp: b.time,
    }));
  }, [chartsData, dash]);

  const shortHr = dash?.short_window_hashrate;
  const activeHeight = BigInt(supplyData?.height ?? dash?.active?.height ?? 0);
  const storage = dash?.storage ?? {};

  const prunedDisplay = useMemo(() => {
    const prunedCount = storage.pruned_block_count;
    const cutoff = dash?.pruned_below ?? 0;
    if (prunedCount === 0 && cutoff === 0) return "No blocks pruned";
    if (typeof prunedCount === "number" && prunedCount > 0) {
      return `${prunedCount.toLocaleString("en-US")} pruned (cutoff height #${cutoff.toLocaleString("en-US")})`;
    }
    if (cutoff > 0) {
      return `Cutoff height #${cutoff.toLocaleString("en-US")}`;
    }
    if (prunedCount === 0) return "No blocks pruned";
    return "Unavailable";
  }, [storage.pruned_block_count, dash?.pruned_below]);

  const comparisonLabel = useMemo(() => {
    const state = statusData?.comparison_state ?? dash?.comparison_state ?? "comparison_unavailable";
    if (state === "agreed") return "Agreed with second source";
    if (state === "tip_mismatch") return "Tip mismatch detected";
    return "Comparison unavailable (single source)";
  }, [statusData?.comparison_state, dash?.comparison_state]);

  const handleSortToggle = (col: string) => {
    setAddrOffset(0);
    if (addrSort === col) {
      setAddrDir((d) => (d === "desc" ? "asc" : "desc"));
    } else {
      setAddrSort(col);
      setAddrDir(col === "address" ? "asc" : "desc");
    }
  };

  const switchAddrTab = (next: "balances" | "blocks" | "transfers") => {
    setAddrTab(next);
    setAddrOffset(0);
    setAddrDir("desc");
    setAddrSort(next === "balances" ? "balance" : next === "blocks" ? "blocks" : "tx_count");
  };

  const pageHeading =
    tab === "overview"
      ? "Block Explorer"
      : tab === "blocks"
        ? "Canonical Blocks"
        : tab === "transactions"
          ? "Recent Transfers"
          : tab === "addresses"
            ? "Address Rankings"
            : tab === "mempool"
              ? "Live Mempool"
              : tab === "supply"
                ? "Supply & Reward Schedule"
                : tab === "status"
                  ? "Network Status & Archive Storage"
                  : tab === "charts"
                    ? "Chain Charts"
                    : entityKind === "block"
                      ? "Block Detail"
                      : entityKind === "tx"
                        ? "Transaction Detail"
                        : entityKind === "address"
                          ? "Address Detail"
                          : "Search Result";

  return (
    <section className="section" aria-labelledby="explorer-heading">
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          flexWrap: "wrap",
          gap: 10,
          marginBottom: 12,
        }}
      >
        <h1 id="explorer-heading" tabIndex={-1} style={{ margin: 0, fontSize: 26 }}>
          {pageHeading}
        </h1>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }} className="no-print">
          <span style={{ fontSize: 12, color: "var(--muted)" }}>Timestamps:</span>
          <button
            type="button"
            className="upow-btn sm"
            aria-pressed={timeMode === "utc"}
            onClick={() => setTimeMode((m) => (m === "utc" ? "relative" : "utc"))}
          >
            {timeMode === "utc" ? "UTC (exact)" : "Relative age"}
          </button>
        </div>
      </div>

      {/* Section Navigation */}
      <nav aria-label="Explorer sections" className="upow-tab-strip no-print" style={{ marginBottom: 16 }}>
        {EXPLORER_SECTIONS.map((s) => (
          <a
            key={s.id}
            href={s.href}
            className="upow-tab"
            aria-current={tab === s.id ? "page" : undefined}
            style={
              tab === s.id
                ? { color: "var(--accent-strong)", borderBottomColor: "var(--accent-strong)", textDecoration: "none" }
                : { textDecoration: "none" }
            }
            onClick={(e) => {
              e.preventDefault();
              onNavigate(s.href);
            }}
          >
            {s.label}
          </a>
        ))}
      </nav>

      {/* Labelled Universal Search */}
      <form className="search-bar no-print" onSubmit={handleSearchSubmit} role="search" aria-label="Universal blockchain search">
        <div className="field-grow">
          <label className="upow-label" htmlFor="explorer-search-input">
            Search height, block ID, transaction ID, or ut21 address
          </label>
          <input
            id="explorer-search-input"
            className="upow-input mono"
            placeholder="e.g. 1127, 96-hex ID, or ut21…"
            value={searchQ}
            onChange={(e) => setSearchQ(e.target.value)}
          />
        </div>
        <div style={{ width: 150, flex: "none" }}>
          <label className="upow-label" htmlFor="explorer-search-filter">
            Record type
          </label>
          <select
            id="explorer-search-filter"
            className="upow-select"
            value={searchFilter}
            onChange={(e) => setSearchFilter(e.target.value as "all" | "block" | "tx" | "address")}
          >
            <option value="all">All records</option>
            <option value="block">Blocks</option>
            <option value="tx">Transactions</option>
            <option value="address">Addresses</option>
          </select>
        </div>
        <button type="submit" className="upow-btn primary">
          <Search size={14} aria-hidden="true" />
          Search
        </button>
        {(searchQ || searchFilter !== "all" || tab === "detail") && (
          <button
            type="button"
            className="upow-btn ghost"
            onClick={() => {
              setSearchQ("");
              setSearchFilter("all");
              setSearchRes(null);
              setSearchErr("");
              onNavigate("/explorer");
            }}
          >
            Clear
          </button>
        )}
      </form>

      {/* OVERVIEW */}
      {tab === "overview" && (
        <>
          <div className="upow-metric-grid" style={{ marginBottom: 16 }}>
            <MetricCard
              label="Block Height"
              value={dash ? dash.active.height.toLocaleString("en-US") : "—"}
              sub={shortHr ? `Last block ${formatBlockAge(shortHr.tip_age_secs)}` : undefined}
            />
            <MetricCard
              label="12-Block Est. Hashrate"
              value={
                shortHr?.display_state === "stale"
                  ? "Stale"
                  : shortHr?.estimated_hps !== null && shortHr?.estimated_hps !== undefined
                    ? formatHashrateAuto(shortHr.estimated_hps)
                    : "Unavailable"
              }
              sub={shortHr ? `${shortHr.interval_count} intervals` : undefined}
            />
            <MetricCard
              label="Circulating Supply"
              value={dash ? formatAtomic(dash.supply.circulating_atomic, 2) : "—"}
              sub="UPOW · minted minus burned"
            />
            <MetricCard
              label="Pending Mempool"
              value={dash?.mempool !== null && dash?.mempool !== undefined ? String(dash.mempool) : "—"}
              sub={plural(dash?.peers, "connected peer")}
            />
          </div>

          <div className="two-col">
            <div className="upow-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                <h2 style={{ margin: 0, fontSize: 15 }}>Latest Blocks</h2>
                <a
                  href="/explorer/blocks"
                  className="upow-btn sm ghost"
                  onClick={(e) => {
                    e.preventDefault();
                    onNavigate("/explorer/blocks");
                  }}
                >
                  View all
                </a>
              </div>
              <div className="upow-table-wrap desktop-table" role="region" aria-label="Latest blocks table" tabIndex={0}>
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Height</th>
                      <th>Txs</th>
                      <th>Size</th>
                      <th>Time</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(dash?.blocks ?? []).slice(0, 8).map((b) => (
                      <tr key={b.block_id}>
                        <td className="tabular">
                          <a
                            href={`/explorer/block/${b.height}`}
                            style={{ color: "var(--accent-strong)" }}
                            onClick={(e) => {
                              e.preventDefault();
                              openEntity(String(b.height), "block");
                            }}
                          >
                            #{b.height.toLocaleString("en-US")}
                          </a>
                        </td>
                        <td className="tabular">{b.tx_count ?? "—"}</td>
                        <td className="tabular">{formatBytes(b.bytes)}</td>
                        <td className="tabular" style={{ whiteSpace: "nowrap" }}>
                          {formatTimestamp(b.time, timeMode)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <div className="mobile-records">
                {(dash?.blocks ?? []).slice(0, 6).map((b) => (
                  <div className="mobile-record-card" key={b.block_id}>
                    <div className="mobile-record-row">
                      <span>Block</span>
                      <a
                        href={`/explorer/block/${b.height}`}
                        style={{ color: "var(--accent-strong)", fontWeight: 600 }}
                        onClick={(e) => {
                          e.preventDefault();
                          openEntity(String(b.height), "block");
                        }}
                      >
                        #{b.height.toLocaleString("en-US")}
                      </a>
                    </div>
                    <div className="mobile-record-row">
                      <span>Txs / Size</span>
                      <span className="tabular">{b.tx_count ?? "—"} / {formatBytes(b.bytes)}</span>
                    </div>
                    <div className="mobile-record-row">
                      <span>Time</span>
                      <span className="tabular">{formatTimestamp(b.time, timeMode)}</span>
                    </div>
                  </div>
                ))}
              </div>
            </div>

            <div className="upow-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                <h2 style={{ margin: 0, fontSize: 15 }}>Latest Transfers</h2>
                <a
                  href="/explorer/transactions"
                  className="upow-btn sm ghost"
                  onClick={(e) => {
                    e.preventDefault();
                    onNavigate("/explorer/transactions");
                  }}
                >
                  View all
                </a>
              </div>
              {(dash?.transactions ?? []).length === 0 ? (
                <div style={{ color: "var(--muted)", fontSize: 13, padding: "12px 0" }}>
                  No ordinary transfers recorded in recent blocks yet. The network is currently quiet or carrying coinbase rewards only.
                </div>
              ) : (
                <>
                  <div className="upow-table-wrap desktop-table" role="region" aria-label="Latest transfers table" tabIndex={0}>
                    <table className="upow-table">
                      <thead>
                        <tr>
                          <th>Tx ID</th>
                          <th>Block</th>
                          <th>External</th>
                          <th>Fee</th>
                        </tr>
                      </thead>
                      <tbody>
                        {(dash?.transactions ?? []).slice(0, 8).map((tx) => (
                          <tr key={tx.txid}>
                            <td className="mono">
                              <a
                                href={`/explorer/tx/${tx.txid}`}
                                style={{ color: "var(--accent-strong)" }}
                                onClick={(e) => {
                                  e.preventDefault();
                                  openEntity(tx.txid, "tx");
                                }}
                              >
                                {shortId(tx.txid, 8, 6)}
                              </a>
                            </td>
                            <td className="tabular">#{tx.height.toLocaleString("en-US")}</td>
                            <td className="tabular">
                              {tx.transferred_atomic ? `${formatAtomic(tx.transferred_atomic, 4)} UPOW` : "—"}
                            </td>
                            <td className="tabular">{formatAtomic(tx.fee_atomic, 8)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                  <div className="mobile-records">
                    {(dash?.transactions ?? []).slice(0, 6).map((tx) => (
                      <div className="mobile-record-card" key={tx.txid}>
                        <div className="mobile-record-row">
                          <span>Tx ID</span>
                          <a
                            href={`/explorer/tx/${tx.txid}`}
                            className="mono"
                            style={{ color: "var(--accent-strong)" }}
                            onClick={(e) => {
                              e.preventDefault();
                              openEntity(tx.txid, "tx");
                            }}
                          >
                            {shortId(tx.txid, 8, 6)}
                          </a>
                        </div>
                        <div className="mobile-record-row">
                          <span>Block / Fee</span>
                          <span className="tabular">#{tx.height} / {formatAtomic(tx.fee_atomic, 8)}</span>
                        </div>
                      </div>
                    ))}
                  </div>
                </>
              )}
            </div>
          </div>
        </>
      )}

      {/* BLOCKS */}
      {tab === "blocks" && (
        <div className="upow-card">
          <div style={{ fontSize: 12.5, color: "var(--muted)", marginBottom: 10 }}>
            Showing latest {(dash?.blocks ?? []).length} canonical blocks on {NETWORK_NAME}
            {lastDashOkAt ? ` · Updated ${formatTimestamp(lastDashOkAt, timeMode)}` : ""}
          </div>
          <div className="upow-table-wrap desktop-table" role="region" aria-label="Canonical blocks table" tabIndex={0}>
            <table className="upow-table">
              <thead>
                <tr>
                  <th>Height</th>
                  <th>Txs</th>
                  <th>Size</th>
                  <th>Time</th>
                  <th>Block ID</th>
                </tr>
              </thead>
              <tbody>
                {(dash?.blocks ?? []).map((b) => (
                  <tr key={b.block_id}>
                    <td className="tabular">
                      <a
                        href={`/explorer/block/${b.height}`}
                        style={{ color: "var(--accent-strong)" }}
                        onClick={(e) => {
                          e.preventDefault();
                          openEntity(String(b.height), "block");
                        }}
                      >
                        #{b.height.toLocaleString("en-US")}
                      </a>
                    </td>
                    <td className="tabular">{b.tx_count ?? "—"}</td>
                    <td className="tabular">{formatBytes(b.bytes)}</td>
                    <td className="tabular">{formatTimestamp(b.time, timeMode)}</td>
                    <td className="mono">{shortId(b.block_id, 10, 8)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <div className="mobile-records">
            {(dash?.blocks ?? []).map((b) => (
              <div className="mobile-record-card" key={b.block_id}>
                <div className="mobile-record-row">
                  <span>Height</span>
                  <a
                    href={`/explorer/block/${b.height}`}
                    style={{ color: "var(--accent-strong)", fontWeight: 600 }}
                    onClick={(e) => {
                      e.preventDefault();
                      openEntity(String(b.height), "block");
                    }}
                  >
                    #{b.height.toLocaleString("en-US")}
                  </a>
                </div>
                <div className="mobile-record-row">
                  <span>Txs / Size</span>
                  <span className="tabular">{b.tx_count ?? "—"} / {formatBytes(b.bytes)}</span>
                </div>
                <div className="mobile-record-row">
                  <span>Time</span>
                  <span className="tabular">{formatTimestamp(b.time, timeMode)}</span>
                </div>
                <div className="mobile-record-row">
                  <span>ID</span>
                  <span className="mono">{shortId(b.block_id, 10, 8)}</span>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* TRANSACTIONS */}
      {tab === "transactions" && (
        <div className="upow-card">
          {(dash?.transactions ?? []).length === 0 ? (
            <div style={{ color: "var(--muted)", fontSize: 13 }}>
              No ordinary transfers in recent retained blocks. Check{" "}
              <a
                href="/explorer/blocks"
                style={{ color: "var(--accent-strong)" }}
                onClick={(e) => {
                  e.preventDefault();
                  onNavigate("/explorer/blocks");
                }}
              >
                Blocks
              </a>{" "}
              to inspect coinbase rewards.
            </div>
          ) : (
            <div className="upow-table-wrap" role="region" aria-label="Recent transfers table" tabIndex={0}>
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>Tx ID</th>
                    <th>Height</th>
                    <th>External Transfer</th>
                    <th>Fee (UPOW)</th>
                    <th>Burn (UPOW)</th>
                  </tr>
                </thead>
                <tbody>
                  {(dash?.transactions ?? []).map((tx) => (
                    <tr key={tx.txid}>
                      <td className="mono">
                        <a
                          href={`/explorer/tx/${tx.txid}`}
                          style={{ color: "var(--accent-strong)" }}
                          onClick={(e) => {
                            e.preventDefault();
                            openEntity(tx.txid, "tx");
                          }}
                        >
                          {shortId(tx.txid, 10, 8)}
                        </a>
                      </td>
                      <td className="tabular">#{tx.height.toLocaleString("en-US")}</td>
                      <td className="tabular">
                        {tx.transferred_atomic ? `${formatAtomic(tx.transferred_atomic, 8)} UPOW` : "—"}
                      </td>
                      <td className="tabular">{formatAtomic(tx.fee_atomic, 8)}</td>
                      <td className="tabular">{formatAtomic(tx.burn_atomic, 8)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      {/* ADDRESSES */}
      {tab === "addresses" && (
        <>
          <div style={{ fontSize: 12.5, color: "var(--muted)", marginBottom: 10 }}>
            {addrPage
              ? `Snapshot block #${addrPage.snapshot_height.toLocaleString("en-US")} · Coverage: ${addrPage.coverage} · ${addrPage.matched_addresses.toLocaleString("en-US")} matched. Payout concentration does not establish distinct miner identities.`
              : "Loading snapshot rankings…"}
          </div>
          <div className="upow-tab-strip" role="tablist" aria-label="Address ranking tabs" style={{ marginBottom: 12 }}>
            <button type="button" role="tab" className="upow-tab" aria-selected={addrTab === "balances"} onClick={() => switchAddrTab("balances")}>
              Balances
            </button>
            <button type="button" role="tab" className="upow-tab" aria-selected={addrTab === "blocks"} onClick={() => switchAddrTab("blocks")}>
              Blocks Mined
            </button>
            <button type="button" role="tab" className="upow-tab" aria-selected={addrTab === "transfers"} onClick={() => switchAddrTab("transfers")}>
              Outgoing Transfers
            </button>
          </div>
          <div className="search-bar">
            <div className="field-grow">
              <label className="upow-label" htmlFor="addr-filter-input">Filter addresses</label>
              <input
                id="addr-filter-input"
                className="upow-input mono"
                placeholder="Prefix or substring (ut21…)"
                value={addrFilter}
                onChange={(e) => {
                  setAddrOffset(0);
                  setAddrFilter(e.target.value);
                }}
              />
            </div>
            {addrTab !== "balances" && (
              <div style={{ width: 130, flex: "none" }}>
                <label className="upow-label" htmlFor="addr-window-select">Window</label>
                <select
                  id="addr-window-select"
                  className="upow-select"
                  value={addrWindow}
                  onChange={(e) => {
                    setAddrOffset(0);
                    setAddrWindow(e.target.value as "24h" | "7d" | "30d" | "all");
                  }}
                >
                  <option value="24h">Last 24h</option>
                  <option value="7d">Last 7d</option>
                  <option value="30d">Last 30d</option>
                  <option value="all">All time</option>
                </select>
              </div>
            )}
          </div>
          {addrErr && (
            <div className="upow-card" role="alert" style={{ borderColor: "var(--bad)", marginBottom: 12, fontSize: 13 }}>
              {addrErr}
            </div>
          )}
          <div className="upow-card">
            <div className="upow-table-wrap desktop-table" role="region" aria-label="Address rankings table" tabIndex={0}>
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>#</th>
                    <th>
                      <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("address")}>
                        Address
                      </button>
                    </th>
                    {addrTab === "balances" && (
                      <>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("balance")}>Total (UPOW)</button></th>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("spendable")}>Available</button></th>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("utxos")}>UTXOs</button></th>
                      </>
                    )}
                    {addrTab === "blocks" && (
                      <>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("blocks")}>Blocks Mined</button></th>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("rewards")}>Rewards (UPOW)</button></th>
                        <th>Last Block</th>
                      </>
                    )}
                    {addrTab === "transfers" && (
                      <>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("tx_count")}>Outgoing Txs</button></th>
                        <th><button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("transferred")}>External Sent</button></th>
                        <th>Last Block</th>
                      </>
                    )}
                  </tr>
                </thead>
                <tbody>
                  {(addrPage?.rows ?? []).length === 0 ? (
                    <tr>
                      <td colSpan={5} style={{ color: "var(--muted)", padding: "18px 8px" }}>
                        No addresses match this tab and window.
                      </td>
                    </tr>
                  ) : (
                    (addrPage?.rows ?? []).map((row) => (
                      <tr key={String(row.address)}>
                        <td className="tabular">{String(row.rank)}</td>
                        <td className="mono">
                          <a
                            href={`/explorer/address/${String(row.address)}`}
                            style={{ color: "var(--accent-strong)" }}
                            onClick={(e) => {
                              e.preventDefault();
                              openEntity(String(row.address), "address");
                            }}
                          >
                            {shortId(String(row.address), 12, 8)}
                          </a>
                        </td>
                        {addrTab === "balances" && (
                          <>
                            <td className="tabular">{formatAtomic(String(row.total_atomic ?? "0"), 4)}</td>
                            <td className="tabular">{formatAtomic(String(row.spendable_atomic ?? "0"), 4)}</td>
                            <td className="tabular">{String(row.utxos ?? 0)}</td>
                          </>
                        )}
                        {addrTab === "blocks" && (
                          <>
                            <td className="tabular">{String(row.blocks_mined ?? 0)}</td>
                            <td className="tabular">{formatAtomic(String(row.rewards_atomic ?? "0"), 2)}</td>
                            <td className="tabular">#{String(row.last_block_height ?? 0)}</td>
                          </>
                        )}
                        {addrTab === "transfers" && (
                          <>
                            <td className="tabular">{String(row.tx_count ?? 0)}</td>
                            <td className="tabular">{formatAtomic(String(row.transferred_atomic ?? "0"), 4)}</td>
                            <td className="tabular">#{String(row.last_block_height ?? 0)}</td>
                          </>
                        )}
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
            <div className="mobile-records">
              {(addrPage?.rows ?? []).map((row) => (
                <div className="mobile-record-card" key={String(row.address)}>
                  <div className="mobile-record-row">
                    <span>#{String(row.rank)}</span>
                    <a
                      href={`/explorer/address/${String(row.address)}`}
                      className="mono"
                      style={{ color: "var(--accent-strong)" }}
                      onClick={(e) => {
                        e.preventDefault();
                        openEntity(String(row.address), "address");
                      }}
                    >
                      {shortId(String(row.address), 10, 6)}
                    </a>
                  </div>
                  {addrTab === "balances" && (
                    <div className="mobile-record-row">
                      <span>Total / UTXOs</span>
                      <span className="tabular">{formatAtomic(String(row.total_atomic ?? "0"), 4)} / {String(row.utxos ?? 0)}</span>
                    </div>
                  )}
                  {addrTab === "blocks" && (
                    <div className="mobile-record-row">
                      <span>Mined / Rewards</span>
                      <span className="tabular">{String(row.blocks_mined ?? 0)} / {formatAtomic(String(row.rewards_atomic ?? "0"), 2)}</span>
                    </div>
                  )}
                  {addrTab === "transfers" && (
                    <div className="mobile-record-row">
                      <span>Txs / Sent</span>
                      <span className="tabular">{String(row.tx_count ?? 0)} / {formatAtomic(String(row.transferred_atomic ?? "0"), 4)}</span>
                    </div>
                  )}
                </div>
              ))}
            </div>
            {addrPage && (
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 12, fontSize: 12 }}>
                <span style={{ color: "var(--muted)" }}>
                  Showing {addrPage.rows.length ? addrPage.offset + 1 : 0}–{addrPage.offset + addrPage.rows.length} of {addrPage.matched_addresses}
                </span>
                <div style={{ display: "flex", gap: 6 }}>
                  <button type="button" className="upow-btn sm" disabled={addrPage.previous_offset === null} onClick={() => setAddrOffset(addrPage.previous_offset ?? 0)}>
                    Previous
                  </button>
                  <button type="button" className="upow-btn sm" disabled={addrPage.next_offset === null} onClick={() => setAddrOffset(addrPage.next_offset ?? 0)}>
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        </>
      )}

      {/* MEMPOOL */}
      {tab === "mempool" && (
        <>
          <div className="search-bar">
            <div className="field-grow">
              <label className="upow-label" htmlFor="mempool-filter-input">
                Filter pending transactions by transaction ID
              </label>
              <input
                id="mempool-filter-input"
                className="upow-input mono"
                placeholder="Paste txid prefix or full 96-hex ID"
                value={mempoolFilter}
                onChange={(e) => setMempoolFilter(e.target.value)}
              />
            </div>
            {mempoolFilter && (
              <button type="button" className="upow-btn ghost" onClick={() => setMempoolFilter("")}>
                Clear Filter
              </button>
            )}
            <button type="button" className="upow-btn" onClick={() => void loadMempool()} disabled={mempoolLoading}>
              {mempoolLoading ? "Refreshing…" : "Refresh"}
            </button>
          </div>
          <div className="upow-card">
            <div style={{ fontSize: 12, color: "var(--muted)", marginBottom: 10 }}>
              Source: {mempoolData?.source ?? "pilot"} ·{" "}
              {mempoolUpdatedAt ? `Last checked ${formatTimestamp(mempoolUpdatedAt, timeMode)}` : "Waiting for first snapshot"}
              {mempoolData?.available ? ` · Completeness: ${mempoolData.complete ? "complete" : "partial"}` : ""}
            </div>
            {mempoolErr ? (
              <div role="alert" style={{ color: "var(--bad)", fontSize: 13 }}>
                Failed to read mempool ({mempoolErr}).
              </div>
            ) : !mempoolData && mempoolLoading ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>Loading mempool snapshot…</div>
            ) : !mempoolData?.available ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>
                Live mempool snapshot is currently unavailable or out of sync with the active tip.
              </div>
            ) : (mempoolData.rows ?? []).length === 0 ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>
                The mempool is empty (0 pending transactions).
              </div>
            ) : filteredMempoolRows.length === 0 ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>
                No pending transactions match “{mempoolFilter}” ({mempoolData.rows.length} total pending).
              </div>
            ) : (
              <div className="upow-table-wrap" role="region" aria-label="Pending mempool transactions" tabIndex={0}>
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Transaction ID</th>
                      <th>First Seen</th>
                      <th>Status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredMempoolRows.map((row) => (
                      <tr key={String(row.txid)}>
                        <td className="mono">
                          <a
                            href={`/explorer/tx/${String(row.txid)}`}
                            style={{ color: "var(--accent-strong)" }}
                            onClick={(e) => {
                              e.preventDefault();
                              openEntity(String(row.txid), "tx");
                            }}
                          >
                            {shortId(String(row.txid), 12, 8)}
                          </a>
                        </td>
                        <td className="tabular">
                          {row.seen_unix_ms ? formatTimestamp(Math.floor(Number(row.seen_unix_ms) / 1000), timeMode) : "—"}
                        </td>
                        <td><StatusBadge tone="warn">Pending</StatusBadge></td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </>
      )}

      {/* SUPPLY (WEB04) */}
      {tab === "supply" && (
        <>
          {supplyErr && (
            <div className="upow-card" role="alert" style={{ borderColor: "var(--bad)", marginBottom: 14, fontSize: 13 }}>
              Supply endpoint unavailable ({supplyErr}). Showing latest dashboard snapshot if available.
            </div>
          )}
          <div className="upow-metric-grid" style={{ marginBottom: 16 }}>
            <MetricCard
              label="Total Minted"
              value={
                supplyData
                  ? formatAtomic(supplyData.minted_atomic, 2)
                  : dash
                    ? formatAtomic(dash.minted_atomic, 2)
                    : "—"
              }
              sub="UPOW · Zero premine"
            />
            <MetricCard
              label="Total Burned"
              value={
                supplyData
                  ? formatAtomic(supplyData.burned_atomic, 4)
                  : dash
                    ? formatAtomic(dash.burned_atomic, 4)
                    : "—"
              }
              sub="UPOW · Explicit protocol burns"
            />
            <MetricCard
              label="Circulating Supply"
              value={
                supplyData
                  ? formatAtomic(supplyData.circulating_atomic, 2)
                  : dash
                    ? formatAtomic(dash.supply.circulating_atomic, 2)
                    : "—"
              }
              sub="Minted minus burned (incl. immature)"
            />
            <MetricCard
              label="Maximum Supply"
              value="No fixed maximum"
              sub="Current subsidy: smooth-6y-annual"
            />
          </div>
          <HalvingScheduleChart
            currentHeight={activeHeight}
            observedAvgBlockSecs={shortHr?.avg_block_seconds ?? dash?.average_block_seconds}
          />
          <div className="upow-card" style={{ marginTop: 14, fontSize: 12.5, color: "var(--muted)" }}>
            <strong style={{ color: "var(--ink)" }}>Accounting note:</strong> Block subsidy creates supply,
            transaction fees redistribute existing coins to miners, and explicit protocol burns destroy supply.
            Before the permanent tail at block 1,577,881, scheduled gross issuance is 775,791,000 UPOW. At nominal
            120s spacing, the permanent 100 UPOW/block tail adds 26,298,000 UPOW/year before burns.
            {supplyData?.history_note ? ` ${supplyData.history_note}` : ""}
          </div>
        </>
      )}

      {/* NETWORK STATUS & ARCHIVE STORAGE (WEB05) */}
      {tab === "status" && (
        <>
          <div className="upow-card" style={{ marginBottom: 14, fontSize: 13 }}>
            <strong>Observed State:</strong>{" "}
            <StatusBadge tone={statusData?.components?.node === "healthy" ? "ok" : "warn"}>
              {statusData?.components?.node ?? (dash?.live ? "healthy" : "unavailable")}
            </StatusBadge>{" "}
            · Scope: {NETWORK_NAME} · Sources: {statusData?.source_count ?? 1} · {comparisonLabel}
            {statusData?.observed_at_unix && (
              <span style={{ color: "var(--muted)" }}>
                {" "}· Last sample {formatTimestamp(statusData.observed_at_unix, timeMode)}
              </span>
            )}
          </div>

          <div className="status-grid">
            <MetricCard label="Connected Peers" value={plural(statusData?.peer_count ?? dash?.peers, "peer")} />
            <MetricCard
              label="Pending Transactions"
              value={dash?.mempool !== null && dash?.mempool !== undefined ? plural(dash.mempool, "pending transaction") : "Unavailable"}
            />
            <MetricCard label="Node Mode" value={storage.owner_index_enabled ? "Archive + Owner Index" : "Full Node"} />
            <MetricCard
              label="Archive Storage"
              value={storage.archive_storage_bytes !== undefined && storage.archive_storage_bytes !== null ? formatBytes(storage.archive_storage_bytes) : "Unavailable"}
              sub={
                storage.archive_storage_bytes !== undefined && storage.archive_storage_bytes !== null
                  ? "DB + WAL + SHM (spool listed separately)"
                  : undefined
              }
            />
          </div>

          <div className="upow-card" style={{ marginBottom: 14 }}>
            <h2 style={{ margin: "0 0 12px", fontSize: 16 }}>Storage &amp; Index Breakdown</h2>
            <dl className="def-list tabular">
              <dt>Block records (incl. pruned)</dt>
              <dd>{storage.block_count !== undefined && storage.block_count !== null ? storage.block_count.toLocaleString("en-US") : "Unavailable"}</dd>
              <dt>Header records</dt>
              <dd>{storage.header_count !== undefined && storage.header_count !== null ? storage.header_count.toLocaleString("en-US") : "Unavailable"}</dd>
              <dt>UTXO count</dt>
              <dd>{storage.utxo_count !== undefined && storage.utxo_count !== null ? storage.utxo_count.toLocaleString("en-US") : "Unavailable"}</dd>
              <dt>Pruned blocks</dt>
              <dd>{prunedDisplay}</dd>
              <dt>Database file (DB)</dt>
              <dd>{formatExactBytes(storage.db_file_bytes)}</dd>
              <dt>Write-ahead log (WAL)</dt>
              <dd>{formatExactBytes(storage.wal_file_bytes)}</dd>
              <dt>Shared memory (SHM)</dt>
              <dd>{formatExactBytes(storage.shm_file_bytes)}</dd>
              <dt>Spool (separate)</dt>
              <dd>{formatExactBytes(storage.spool_bytes ?? dash?.spool_bytes)}</dd>
              <dt>Allocated bytes</dt>
              <dd>{formatExactBytes(storage.allocated_bytes)}</dd>
              <dt>Reusable pages</dt>
              <dd>{formatExactBytes(storage.reusable_bytes)}</dd>
              <dt>Canonical chain payload</dt>
              <dd>{formatExactBytes(storage.canonical_chain_bytes)}</dd>
              <dt>Owner index enabled</dt>
              <dd>{storage.owner_index_enabled === true ? "Enabled" : storage.owner_index_enabled === false ? "Disabled" : "Unavailable"}</dd>
            </dl>
          </div>

          <details className="upow-card" open>
            <summary style={{ cursor: "pointer", fontWeight: 600, fontSize: 14 }}>
              Component readiness, tips &amp; measurement definitions
            </summary>
            <dl className="def-list" style={{ marginTop: 12 }}>
              <dt>Explorer</dt>
              <dd>{statusData?.components?.explorer ?? "healthy"}</dd>
              <dt>Node</dt>
              <dd>{statusData?.components?.node ?? "unavailable"}</dd>
              <dt>Gateway</dt>
              <dd>{statusData?.components?.gateway ?? "not_probed"}</dd>
              <dt>Job provider</dt>
              <dd>{statusData?.components?.job_provider ?? "not_probed"}</dd>
              <dt>Sync stage</dt>
              <dd>{statusData?.sync_stage ?? "unavailable"}</dd>
              <dt>Comparison state</dt>
              <dd>{statusData?.comparison_state ?? dash?.comparison_state ?? "comparison_unavailable"}</dd>
              <dt>Build revision</dt>
              <dd className="mono">{statusData?.git_revision ?? dash?.git_revision ?? "Unknown"} (v{APP_VERSION})</dd>
              <dt>Chain ID</dt>
              <dd className="mono">{CHAIN_ID}</dd>
              <dt>Genesis ID</dt>
              <dd className="mono">{GENESIS_ID}</dd>
              <dt>Scope note</dt>
              <dd style={{ color: "var(--muted)" }}>
                {statusData?.scope_note ?? "Single operator observation source; independent peer agreement is not established by one node."}
              </dd>
            </dl>
          </details>
        </>
      )}

      {/* CHARTS */}
      {tab === "charts" && (
        <>
          {chartsErr && (
            <div className="upow-card" role="alert" style={{ borderColor: "var(--bad)", marginBottom: 14, fontSize: 13 }}>
              Charts endpoint unavailable ({chartsErr}). Showing recent dashboard window.
            </div>
          )}
          <div style={{ display: "grid", gap: 16 }}>
            <BlockSizeChart
              points={blockChartPoints}
              onSelectHeight={(h) => openEntity(String(h), "block")}
            />
            <div className="upow-card">
              <h2 style={{ margin: "0 0 8px", fontSize: 15 }}>Recent Payout Address Distribution</h2>
              <p style={{ margin: "0 0 10px", fontSize: 12, color: "var(--muted)" }}>
                {chartsData?.note ?? "Payout addresses do not establish distinct individuals."}
              </p>
              {(chartsData?.miner_distribution ?? []).length === 0 ? (
                <div style={{ fontSize: 13, color: "var(--muted)" }}>No distribution data available.</div>
              ) : (
                <div className="upow-table-wrap" role="region" aria-label="Payout distribution table" tabIndex={0}>
                  <table className="upow-table">
                    <thead>
                      <tr>
                        <th>Payout Address</th>
                        <th>Blocks (window {chartsData?.window_blocks ?? 0})</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(chartsData?.miner_distribution ?? []).map((m) => (
                        <tr key={m.address}>
                          <td className="mono">
                            <a
                              href={`/explorer/address/${m.address}`}
                              style={{ color: "var(--accent-strong)" }}
                              onClick={(e) => {
                                e.preventDefault();
                                openEntity(m.address, "address");
                              }}
                            >
                              {shortId(m.address, 12, 8)}
                            </a>
                          </td>
                          <td className="tabular">{m.blocks}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </div>
        </>
      )}

      {/* DETAIL VIEW (WEB02 / WEB03) */}
      {tab === "detail" && (
        <>
          {searchLoading && (
            <div className="upow-card loading-fallback" role="status">
              Searching active chain…
            </div>
          )}
          {searchErr && (
            <div className="upow-card" role="alert" style={{ borderColor: "var(--bad)", fontSize: 13 }}>
              {searchErr}
            </div>
          )}
          {filterMismatchMsg && (
            <div className="upow-card" role="status" style={{ borderColor: "var(--warn)", fontSize: 13 }}>
              {filterMismatchMsg} Switch record type to “All records” to display it.
            </div>
          )}
          {searchRes && !filterMismatchMsg && (
            <div className="upow-card">
              <div
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: 8,
                  marginBottom: 14,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <StatusBadge tone="accent">{String(searchRes.type ?? "record").toUpperCase()}</StatusBadge>
                  <strong className="tabular">
                    {searchRes.type === "block"
                      ? `Block #${Number(searchRes.height).toLocaleString("en-US")}`
                      : searchRes.type === "address"
                        ? shortId(String(searchRes.address), 14, 10)
                        : shortId(String(searchRes.txid), 14, 10)}
                  </strong>
                </div>
                <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }} className="no-print">
                  <button
                    type="button"
                    className="upow-btn sm"
                    onClick={() => copyText(window.location.href, "Canonical link copied")}
                  >
                    <Copy size={13} aria-hidden="true" />
                    Copy Link
                  </button>
                  <button
                    type="button"
                    className="upow-btn sm"
                    onClick={() => window.print()}
                  >
                    Print Receipt
                  </button>
                  <button
                    type="button"
                    className="upow-btn sm"
                    onClick={() => downloadJson(`upow-${String(searchRes.type)}.json`, searchRes)}
                  >
                    <Download size={13} aria-hidden="true" />
                    JSON
                  </button>
                  {searchRes.type === "address" && (
                    <button
                      type="button"
                      className="upow-btn sm"
                      onClick={() => {
                        const rows = ((searchRes.activity as Array<Record<string, unknown>>) ?? []).map((a) => [
                          NETWORK_NAME,
                          searchRes.tip_height,
                          a.txid,
                          a.height,
                          a.kind,
                          a.net_atomic,
                          a.fee_atomic,
                          a.burn_atomic,
                        ]);
                        downloadCsv(
                          `upow-address-activity.csv`,
                          ["network", "snapshot_height", "txid", "height", "kind", "net_atomic", "fee_atomic", "burn_atomic"],
                          rows
                        );
                      }}
                    >
                      CSV
                    </button>
                  )}
                </div>
              </div>

              {/* BLOCK DETAIL */}
              {searchRes.type === "block" && (
                <>
                  <div className="upow-metric-grid" style={{ marginBottom: 16 }}>
                    <MetricCard label="Height" value={Number(searchRes.height).toLocaleString("en-US")} />
                    <MetricCard label="Transactions" value={String(searchRes.tx_count ?? "—")} />
                    <MetricCard
                      label="Size"
                      value={formatBytes(Number(searchRes.bytes))}
                      sub={searchRes.utilization_pct ? `${searchRes.utilization_pct}% of 8 MiB` : undefined}
                    />
                    <MetricCard
                      label="Fees"
                      value={searchRes.total_fees_atomic ? formatAtomic(String(searchRes.total_fees_atomic), 8) : "Unavailable"}
                      sub="UPOW"
                    />
                  </div>
                  <dl className="def-list" style={{ marginBottom: 16 }}>
                    <dt>Block ID</dt>
                    <dd className="mono">
                      {String(searchRes.block_id)}{" "}
                      <button type="button" className="upow-btn sm ghost" style={{ minHeight: 22, padding: "0 4px" }} aria-label="Copy block ID" onClick={() => copyText(String(searchRes.block_id), "Block ID")}>
                        <Copy size={12} aria-hidden="true" />
                      </button>
                    </dd>
                    <dt>Parent</dt>
                    <dd className="mono">
                      <a
                        href={`/explorer/block/${String(searchRes.parent_id)}`}
                        style={{ color: "var(--accent-strong)" }}
                        onClick={(e) => {
                          e.preventDefault();
                          openEntity(String(searchRes.parent_id), "block");
                        }}
                      >
                        {String(searchRes.parent_id)}
                      </a>
                    </dd>
                    <dt>Timestamp</dt>
                    <dd className="tabular">{formatTimestamp(Number(searchRes.time), timeMode)}</dd>
                    <dt>Subsidy / Burn</dt>
                    <dd className="tabular">
                      {searchRes.subsidy_atomic ? `${formatAtomic(String(searchRes.subsidy_atomic), 8)} UPOW` : "—"}
                      {" / "}
                      {searchRes.total_burned_atomic ? `${formatAtomic(String(searchRes.total_burned_atomic), 8)} UPOW` : "—"}
                    </dd>
                    <dt>Relative difficulty</dt>
                    <dd className="tabular">{String(searchRes.relative_difficulty ?? "—")} (target {TARGET_BLOCK_SECONDS}s)</dd>
                  </dl>
                  <div className="upow-table-wrap" role="region" aria-label="Block transactions table" tabIndex={0}>
                    <table className="upow-table">
                      <thead>
                        <tr>
                          <th>Transaction ID</th>
                          <th>Type</th>
                          <th>Fee (UPOW)</th>
                          <th>Burn (UPOW)</th>
                          <th>Size</th>
                        </tr>
                      </thead>
                      <tbody>
                        {((searchRes.transactions as Array<Record<string, unknown>>) ?? []).map((tx) => (
                          <tr key={String(tx.txid)}>
                            <td className="mono">
                              <a
                                href={`/explorer/tx/${String(tx.txid)}`}
                                style={{ color: "var(--accent-strong)" }}
                                onClick={(e) => {
                                  e.preventDefault();
                                  openEntity(String(tx.txid), "tx");
                                }}
                              >
                                {shortId(String(tx.txid), 10, 8)}
                              </a>
                            </td>
                            <td>
                              {((tx.badges as string[]) ?? [String(tx.kind)]).map((b) => (
                                <StatusBadge key={b} tone={b === "Protocol Burn" ? "warn" : "default"}>
                                  {b}
                                </StatusBadge>
                              ))}
                            </td>
                            <td className="tabular">{formatAtomic(String(tx.fee_atomic ?? "0"), 8)}</td>
                            <td className="tabular">{formatAtomic(String(tx.burn_atomic ?? "0"), 8)}</td>
                            <td className="tabular">{formatBytes(Number(tx.frame_bytes))}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </>
              )}

              {/* TRANSACTION DETAIL (WEB03 accurate UTXO flows) */}
              {searchRes.type === "transaction" && (() => {
                const isReward = searchRes.kind === "reward";
                const senders = (searchRes.senders as Array<{ address: string; atomic: string }>) ?? [];
                const outputs = (searchRes.outputs as Array<{ address: string; atomic: string; kind: string }>) ?? [];
                const inputs = (searchRes.inputs as Array<{ txid: string; vout: number; address: string | null; atomic: string | null }>) ?? [];
                const externalRecipients = outputs.filter((o) => o.kind === "recipient" || o.kind === "reward");
                const returnedOutputs = outputs.filter((o) => o.kind === "input_address");
                const unclassifiedOutputs = outputs.filter((o) => o.kind === "unclassified");
                const returnedSum = sumBigIntStrings(returnedOutputs.map((o) => o.atomic));
                const burnAtomic = String(searchRes.burn_atomic ?? "0");
                const hasBurn = /^\d+$/.test(burnAtomic) && BigInt(burnAtomic) > 0n;
                const inputsResolved = Boolean(searchRes.inputs_resolved);

                const visibleSenders = showAllSenders ? senders : senders.slice(0, 3);
                const visibleRecipients = showAllRecipients ? externalRecipients : externalRecipients.slice(0, 3);

                return (
                  <div style={{ display: "grid", gap: 14 }}>
                    <div className="upow-metric-grid">
                      <MetricCard label="Block Height" value={`#${Number(searchRes.height).toLocaleString("en-US")}`} />
                      <MetricCard label="Confirmations" value={String(searchRes.confirmations)} />
                      <MetricCard
                        label={isReward ? "Block Reward Payout" : "External Transfer"}
                        value={
                          isReward
                            ? formatAtomic(String(searchRes.output_atomic ?? "0"), 8)
                            : searchRes.transferred_atomic !== null && searchRes.transferred_atomic !== undefined
                              ? formatAtomic(String(searchRes.transferred_atomic), 8)
                              : "Unavailable"
                        }
                        sub="UPOW"
                      />
                      <MetricCard
                        label="Fee / Explicit Burn"
                        value={`${formatAtomic(String(searchRes.fee_atomic ?? "0"), 8)} / ${formatAtomic(burnAtomic, 8)}`}
                        sub="UPOW"
                        tone={hasBurn ? "warn" : undefined}
                      />
                    </div>

                    {!inputsResolved && !isReward && (
                      <div className="upow-card" style={{ borderColor: "var(--warn)", fontSize: 13 }}>
                        Input ownership is partially unresolved. External transfer and return-to-source amounts cannot be classified without all previous outputs.
                      </div>
                    )}

                    <dl className="def-list">
                      <dt>Transaction ID</dt>
                      <dd className="mono">
                        {String(searchRes.txid)}{" "}
                        <button type="button" className="upow-btn sm ghost" style={{ minHeight: 22, padding: "0 4px" }} aria-label="Copy transaction ID" onClick={() => copyText(String(searchRes.txid), "Transaction ID")}>
                          <Copy size={12} aria-hidden="true" />
                        </button>
                      </dd>
                      <dt>From</dt>
                      <dd>
                        {isReward ? (
                          <span>Block reward (newly issued coins + fees)</span>
                        ) : senders.length === 0 ? (
                          <span style={{ color: "var(--muted)" }}>Unresolved input source(s)</span>
                        ) : (
                          <div style={{ display: "grid", gap: 4 }}>
                            {visibleSenders.map((s) => (
                              <div key={s.address} className="mono" style={{ fontSize: 12.5 }}>
                                <a
                                  href={`/explorer/address/${s.address}`}
                                  style={{ color: "var(--accent-strong)" }}
                                  onClick={(e) => {
                                    e.preventDefault();
                                    openEntity(s.address, "address");
                                  }}
                                >
                                  {s.address}
                                </a>{" "}
                                <span className="tabular" style={{ color: "var(--muted)" }}>
                                  ({formatAtomic(s.atomic, 8)} UPOW)
                                </span>
                              </div>
                            ))}
                            {senders.length > 3 && (
                              <button type="button" className="upow-btn sm ghost" style={{ justifySelf: "start" }} onClick={() => setShowAllSenders((v) => !v)}>
                                {showAllSenders ? "Show fewer" : `+${senders.length - 3} more source address(es)`}
                              </button>
                            )}
                          </div>
                        )}
                      </dd>
                      <dt>To</dt>
                      <dd>
                        {visibleRecipients.length === 0 ? (
                          <span style={{ color: "var(--muted)" }}>
                            {hasBurn
                              ? "No external recipient — explicit Protocol Burn present"
                              : returnedOutputs.length > 0
                                ? "Self-transfer / return to source only"
                                : "No external recipient classified"}
                          </span>
                        ) : (
                          <div style={{ display: "grid", gap: 4 }}>
                            {visibleRecipients.map((o, idx) => (
                              <div key={`${o.address}-${idx}`} className="mono" style={{ fontSize: 12.5 }}>
                                <a
                                  href={`/explorer/address/${o.address}`}
                                  style={{ color: "var(--accent-strong)" }}
                                  onClick={(e) => {
                                    e.preventDefault();
                                    openEntity(o.address, "address");
                                  }}
                                >
                                  {o.address}
                                </a>{" "}
                                <span className="tabular" style={{ color: "var(--muted)" }}>
                                  ({formatAtomic(o.atomic, 8)} UPOW)
                                </span>
                              </div>
                            ))}
                            {externalRecipients.length > 3 && (
                              <button type="button" className="upow-btn sm ghost" style={{ justifySelf: "start" }} onClick={() => setShowAllRecipients((v) => !v)}>
                                {showAllRecipients ? "Show fewer" : `+${externalRecipients.length - 3} more recipient(s)`}
                              </button>
                            )}
                          </div>
                        )}
                      </dd>
                      {returnedOutputs.length > 0 && (
                        <>
                          <dt>Return to source</dt>
                          <dd className="tabular">{formatAtomic(returnedSum, 8)} UPOW ({returnedOutputs.length} output{returnedOutputs.length === 1 ? "" : "s"})</dd>
                        </>
                      )}
                      <dt>Total output sum</dt>
                      <dd className="tabular">{formatAtomic(String(searchRes.output_atomic ?? "0"), 8)} UPOW</dd>
                      <dt>Explicit protocol burn</dt>
                      <dd className="tabular">
                        {hasBurn ? (
                          <StatusBadge tone="warn">{formatAtomic(burnAtomic, 8)} UPOW burned</StatusBadge>
                        ) : (
                          "0.00000000 UPOW"
                        )}
                      </dd>
                    </dl>

                    <details className="upow-card" style={{ background: "var(--surface-2)" }}>
                      <summary style={{ cursor: "pointer", fontWeight: 600, fontSize: 13 }}>
                        Advanced UTXO inputs, outputs &amp; exact atomic values
                      </summary>
                      <div style={{ display: "grid", gap: 12, marginTop: 12 }}>
                        {inputs.length > 0 && (
                          <div className="upow-table-wrap" role="region" aria-label="Raw transaction inputs" tabIndex={0}>
                            <table className="upow-table">
                              <thead>
                                <tr>
                                  <th>Previous Tx ID</th>
                                  <th>Vout</th>
                                  <th>Owner</th>
                                  <th>Atomic (uni)</th>
                                </tr>
                              </thead>
                              <tbody>
                                {inputs.map((inp, idx) => (
                                  <tr key={`${inp.txid}-${inp.vout}-${idx}`}>
                                    <td className="mono">{shortId(inp.txid, 10, 6)}</td>
                                    <td className="tabular">{inp.vout}</td>
                                    <td className="mono">{inp.address ? shortId(inp.address, 10, 6) : "Unresolved"}</td>
                                    <td className="tabular">{inp.atomic ?? "—"}</td>
                                  </tr>
                                ))}
                              </tbody>
                            </table>
                          </div>
                        )}
                        <div className="upow-table-wrap" role="region" aria-label="Raw transaction outputs" tabIndex={0}>
                          <table className="upow-table">
                            <thead>
                              <tr>
                                <th>#</th>
                                <th>Address</th>
                                <th>Classification</th>
                                <th>UPOW</th>
                                <th>Atomic (uni)</th>
                              </tr>
                            </thead>
                            <tbody>
                              {outputs.map((o, idx) => (
                                <tr key={`${o.address}-${idx}`}>
                                  <td className="tabular">{idx}</td>
                                  <td className="mono">{shortId(o.address, 12, 8)}</td>
                                  <td>{txRoleLabel(o.kind)}</td>
                                  <td className="tabular">{formatAtomic(o.atomic, 8)}</td>
                                  <td className="tabular">{o.atomic}</td>
                                </tr>
                              ))}
                            </tbody>
                          </table>
                        </div>
                        {unclassifiedOutputs.length > 0 && (
                          <div style={{ fontSize: 12, color: "var(--warn)" }}>
                            {unclassifiedOutputs.length} output(s) could not be classified because at least one input outpoint is unavailable.
                          </div>
                        )}
                      </div>
                    </details>
                  </div>
                );
              })()}

              {/* PENDING TX */}
              {searchRes.type === "pending_transaction" && (
                <div style={{ fontSize: 13 }}>
                  <StatusBadge tone="warn">Pending in mempool</StatusBadge>
                  <p className="mono" style={{ marginTop: 10 }}>{String(searchRes.txid)}</p>
                  <p style={{ color: "var(--muted)" }}>
                    First seen:{" "}
                    {searchRes.seen_unix_ms
                      ? formatTimestamp(Math.floor(Number(searchRes.seen_unix_ms) / 1000), timeMode)
                      : "Unknown"}
                  </p>
                </div>
              )}

              {/* ADDRESS DETAIL */}
              {searchRes.type === "address" && (
                <div style={{ display: "grid", gap: 14 }}>
                  <div style={{ fontSize: 13 }}>
                    <span style={{ color: "var(--muted)" }}>Address: </span>
                    <span className="mono">{String(searchRes.address)}</span>{" "}
                    <button type="button" className="upow-btn sm ghost" style={{ minHeight: 22, padding: "0 4px" }} aria-label="Copy address" onClick={() => copyText(String(searchRes.address), "Address")}>
                      <Copy size={12} aria-hidden="true" />
                    </button>
                  </div>
                  <div className="upow-metric-grid">
                    <MetricCard label="Total Confirmed" value={formatAtomic(String(searchRes.total_atomic ?? "0"), 8)} sub="UPOW" />
                    <MetricCard label="Spendable (Mature)" value={formatAtomic(String(searchRes.spendable_atomic ?? "0"), 8)} sub="UPOW" />
                    <MetricCard label="Immature Rewards" value={formatAtomic(String(searchRes.immature_atomic ?? "0"), 8)} sub="UPOW" />
                    <MetricCard label="UTXOs" value={String(searchRes.utxos ?? 0)} />
                  </div>
                  <div style={{ fontSize: 12, color: "var(--muted)" }}>
                    Observed at tip #{Number(searchRes.tip_height ?? 0).toLocaleString("en-US")} ·{" "}
                    History coverage: {searchRes.history_complete ? "complete" : "partial (some older block bodies pruned)"}
                  </div>
                  <div className="upow-table-wrap" role="region" aria-label="Address activity table" tabIndex={0}>
                    <table className="upow-table">
                      <thead>
                        <tr>
                          <th>Transaction ID</th>
                          <th>Type</th>
                          <th>Height</th>
                          <th>Net Change (UPOW)</th>
                        </tr>
                      </thead>
                      <tbody>
                        {((searchRes.activity as Array<Record<string, unknown>>) ?? []).length === 0 ? (
                          <tr>
                            <td colSpan={4} style={{ color: "var(--muted)" }}>No recorded activity on retained canonical blocks.</td>
                          </tr>
                        ) : (
                          ((searchRes.activity as Array<Record<string, unknown>>) ?? []).map((a) => (
                            <tr key={String(a.txid)}>
                              <td className="mono">
                                <a
                                  href={`/explorer/tx/${String(a.txid)}`}
                                  style={{ color: "var(--accent-strong)" }}
                                  onClick={(e) => {
                                    e.preventDefault();
                                    openEntity(String(a.txid), "tx");
                                  }}
                                >
                                  {shortId(String(a.txid), 10, 8)}
                                </a>
                              </td>
                              <td>{String(a.kind)}</td>
                              <td className="tabular">#{Number(a.height).toLocaleString("en-US")}</td>
                              <td className="tabular">{formatAtomic(String(a.net_atomic ?? "0"), 8)}</td>
                            </tr>
                          ))
                        )}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>
          )}
        </>
      )}
    </section>
  );
}
