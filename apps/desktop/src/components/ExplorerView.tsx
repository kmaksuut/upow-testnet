import React, { useCallback, useEffect, useMemo, useState } from "react";
import { formatAtomic, formatBytes } from "@upow/network-model";
import {
  ArrowDownLeft,
  ArrowLeft,
  ArrowRight,
  ArrowUpRight,
  Blocks,
  Clock,
  Copy,
  Download,
  Flame,
  Hash,
  Layers,
  MetricCard,
  PaginationBar,
  Pickaxe,
  Search,
  StatusBadge,
  Users,
  Wallet,
  type ToastTone,
} from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import { isValidAtomicDecimal } from "../lib/walletDraftState";
import type {
  BlockDetailDto,
  BlockDetailTxItemDto,
  MempoolTxsPageDto,
  RecentBlockSummary,
  WalletBalanceDto,
} from "../lib/types";

function formatSafeAtomic(value: string | null | undefined, maxDecimals = 8): string {
  if (!isValidAtomicDecimal(value)) return "—";
  return formatAtomic(value, maxDecimals);
}

const EXPLORER_TABS: ExplorerTab[] = ["blocks", "transactions", "addresses", "mempool"];

type ExplorerTab = "blocks" | "transactions" | "addresses" | "mempool";

interface IndexedTxRow {
  height: number;
  block_id: string;
  timestamp: number;
  tx: BlockDetailTxItemDto;
}

interface AddressActivityRow {
  txid?: string;
  kind?: string;
  height?: number;
  confirmations?: number;
  net_atomic?: string;
  fee_atomic?: string;
  burn_atomic?: string;
  timestamp?: number;
}

function shortId(s: string, head = 10, tail = 6): string {
  if (!s) return "—";
  if (s.length <= head + tail + 3) return s;
  return `${s.slice(0, head)}…${s.slice(-tail)}`;
}

function downloadJson(name: string, data: unknown) {
  const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.click();
  URL.revokeObjectURL(url);
}

export function ExplorerView({
  blocks,
  initialQuery,
  onNotify,
}: {
  blocks: RecentBlockSummary[];
  initialQuery: string;
  onNotify: (tone: ToastTone, msg: string) => void;
}) {
  const [tab, setTab] = useState<ExplorerTab>("blocks");
  const [searchText, setSearchText] = useState(initialQuery);
  const [selectedBlock, setSelectedBlock] = useState<BlockDetailDto | null>(null);
  const [selectedTx, setSelectedTx] = useState<IndexedTxRow | null>(null);
  const [txStatusLookup, setTxStatusLookup] = useState<Record<string, unknown> | null>(null);

  const [selectedAddr, setSelectedAddr] = useState<string | null>(null);
  const [addrBalance, setAddrBalance] = useState<WalletBalanceDto | null>(null);
  const [addrActivity, setAddrActivity] = useState<AddressActivityRow[]>([]);
  const [addrActivityOffset, setAddrActivityOffset] = useState(0);
  const [addrActivityDirection, setAddrActivityDirection] = useState<"all" | "incoming" | "outgoing" | "reward">("all");
  const [addrActivityNextOffset, setAddrActivityNextOffset] = useState<number | null>(null);
  const [addrLoading, setAddrLoading] = useState(false);
  const [addrErr, setAddrErr] = useState("");

  const [blocksOffset, setBlocksOffset] = useState(0);
  const [blocksLimit, setBlocksLimit] = useState(25);
  const [txsOffset, setTxsOffset] = useState(0);
  const [txsLimit, setTxsLimit] = useState(25);
  const [blockTxOffset, setBlockTxOffset] = useState(0);
  const [blockTxLimit, setBlockTxLimit] = useState(25);
  const [addrsOffset, setAddrsOffset] = useState(0);
  const [addrsLimit, setAddrsLimit] = useState(25);
  const [mempoolOffset, setMempoolOffset] = useState(0);
  const [mempoolLimit, setMempoolLimit] = useState(25);

  const [recentTxs, setRecentTxs] = useState<IndexedTxRow[]>([]);
  const [recentTxsLoading, setRecentTxsLoading] = useState(false);
  const [mempool, setMempool] = useState<MempoolTxsPageDto | null>(null);
  const [addrFilter, setAddrFilter] = useState("");

  const copy = useCallback(
    (val: string, label: string) => {
      void navigator.clipboard?.writeText(val).then(() => onNotify("ok", `${label} copied`));
    },
    [onNotify]
  );

  const inspectBlock = useCallback(
    async (ref: string) => {
      const clean = ref.trim();
      if (!clean) return;
      try {
        let blockId = clean;
        if (/^\d+$/.test(clean)) {
          const hdr = await callBackend<{ block_id: string }>("fetch_header", { heightOrId: clean });
          blockId = hdr.block_id;
        }
        const det = await callBackend<BlockDetailDto>("fetch_chain_block_detail", { blockId });
        setSelectedBlock(det);
        setBlockTxOffset(0);
        setSelectedTx(null);
        setTxStatusLookup(null);
        setSelectedAddr(null);
        setTab("blocks");
      } catch (e) {
        onNotify("bad", String(e));
      }
    },
    [onNotify]
  );

  const loadAddressActivity = useCallback(
    async (addr: string, direction: "all" | "incoming" | "outgoing" | "reward", offset: number) => {
      setAddrLoading(true);
      setAddrErr("");
      try {
        const act = await callBackend<{ activity?: AddressActivityRow[]; next_offset?: number | null }>(
          "fetch_wallet_activity",
          {
            address: addr,
            direction,
            offset,
          }
        );
        setAddrActivity(Array.isArray(act?.activity) ? act.activity : []);
        setAddrActivityNextOffset(typeof act?.next_offset === "number" ? act.next_offset : null);
      } catch (e) {
        setAddrErr(String(e));
      } finally {
        setAddrLoading(false);
      }
    },
    []
  );

  const inspectAddress = useCallback(
    async (addr: string) => {
      const clean = addr.trim();
      if (!clean.startsWith("ut21")) {
        onNotify("warn", "Enter a valid ut21... UPOW-TESTNET-2 address.");
        return;
      }
      setSelectedAddr(clean);
      setSelectedTx(null);
      setTxStatusLookup(null);
      setAddrErr("");
      setAddrLoading(true);
      setAddrBalance(null);
      setAddrActivity([]);
      setAddrActivityDirection("all");
      setAddrActivityOffset(0);
      setAddrActivityNextOffset(null);
      setTab("addresses");
      try {
        const [bal, act] = await Promise.all([
          callBackend<WalletBalanceDto>("fetch_wallet_balance", { address: clean }),
          callBackend<{ activity?: AddressActivityRow[]; next_offset?: number | null }>("fetch_wallet_activity", {
            address: clean,
            direction: "all",
            offset: 0,
          }).catch(() => ({ activity: [], next_offset: null })),
        ]);
        setAddrBalance(bal);
        setAddrActivity(Array.isArray(act?.activity) ? act.activity : []);
        setAddrActivityNextOffset(typeof act?.next_offset === "number" ? act.next_offset : null);
      } catch (e) {
        setAddrErr(String(e));
      } finally {
        setAddrLoading(false);
      }
    },
    [onNotify]
  );

  const inspectTxById = useCallback(
    async (txid: string) => {
      const clean = txid.trim();
      const hit = recentTxs.find((r) => r.tx.txid === clean);
      if (hit) {
        setSelectedTx(hit);
        setTxStatusLookup(null);
        setSelectedAddr(null);
        setTab("transactions");
        return;
      }
      const inBlock = selectedBlock?.transactions.find((t) => t.txid === clean);
      if (inBlock && selectedBlock) {
        setSelectedTx({
          height: selectedBlock.height,
          block_id: selectedBlock.block_id,
          timestamp: selectedBlock.timestamp,
          tx: inBlock,
        });
        setTxStatusLookup(null);
        setSelectedAddr(null);
        setTab("transactions");
        return;
      }
      try {
        const st = await callBackend<Record<string, unknown>>("fetch_explorer_tx_status", { txid: clean });
        setTxStatusLookup(st);
        setSelectedTx(null);
        setSelectedAddr(null);
        setTab("transactions");
      } catch (e) {
        onNotify("bad", String(e));
      }
    },
    [recentTxs, selectedBlock, onNotify]
  );

  const handleSmartSearch = async (raw: string) => {
    const q = raw.trim();
    if (!q) return;
    if (q.startsWith("ut21")) {
      await inspectAddress(q);
      return;
    }
    if (/^\d+$/.test(q)) {
      await inspectBlock(q);
      return;
    }
    if (/^[0-9a-fA-F]{96}$/.test(q)) {
      // Try block first, fall back to tx status.
      try {
        const det = await callBackend<BlockDetailDto>("fetch_chain_block_detail", { blockId: q });
        setSelectedBlock(det);
        setBlockTxOffset(0);
        setSelectedTx(null);
        setTxStatusLookup(null);
        setSelectedAddr(null);
        setTab("blocks");
        return;
      } catch {
        await inspectTxById(q);
        return;
      }
    }
    onNotify("warn", "Enter a block height, 96-hex block/tx ID, or ut21... address.");
  };

  useEffect(() => {
    if (initialQuery) {
      setSearchText(initialQuery);
      void handleSmartSearch(initialQuery);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialQuery]);

  // Populate Transactions & Addresses tabs from the latest 10 blocks automatically.
  useEffect(() => {
    if ((tab !== "transactions" && tab !== "addresses") || blocks.length === 0) return;
    let cancelled = false;
    setRecentTxsLoading(true);
    const slice = blocks.slice(0, 10);
    Promise.all(
      slice.map((b) =>
        callBackend<BlockDetailDto>("fetch_chain_block_detail", { blockId: b.block_id }).catch(() => null)
      )
    )
      .then((details) => {
        if (cancelled) return;
        const rows: IndexedTxRow[] = [];
        for (const d of details) {
          if (!d) continue;
          for (const tx of d.transactions ?? []) {
            rows.push({
              height: d.height,
              block_id: d.block_id,
              timestamp: d.timestamp,
              tx,
            });
          }
        }
        setRecentTxs(rows);
      })
      .finally(() => {
        if (!cancelled) setRecentTxsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [tab, blocks]);

  useEffect(() => {
    if (tab === "mempool") {
      callBackend<MempoolTxsPageDto>("fetch_mempool_txs", { offset: mempoolOffset, limit: mempoolLimit })
        .then(setMempool)
        .catch(() => setMempool({ total: 0, offset: mempoolOffset, limit: mempoolLimit, items: [] }));
    }
  }, [tab, mempoolOffset, mempoolLimit]);

  const filteredBlocks = useMemo(() => {
    const fq = searchText.trim().toLowerCase();
    if (!fq || fq.startsWith("ut21")) return blocks;
    return blocks.filter((b) => String(b.height).includes(fq) || b.block_id.toLowerCase().includes(fq));
  }, [blocks, searchText]);

  const activeAddresses = useMemo(() => {
    const map = new Map<string, { address: string; txs: number; lastHeight: number; mined: number }>();
    for (const r of recentTxs) {
      for (const s of r.tx.sender_addresses ?? []) {
        const cur = map.get(s) ?? { address: s, txs: 0, lastHeight: r.height, mined: 0 };
        cur.txs += 1;
        cur.lastHeight = Math.max(cur.lastHeight, r.height);
        map.set(s, cur);
      }
      for (const rc of r.tx.recipient_addresses ?? []) {
        const cur = map.get(rc) ?? { address: rc, txs: 0, lastHeight: r.height, mined: 0 };
        cur.txs += 1;
        if (r.tx.is_coinbase) cur.mined += 1;
        cur.lastHeight = Math.max(cur.lastHeight, r.height);
        map.set(rc, cur);
      }
    }
    const fq = addrFilter.trim().toLowerCase();
    return [...map.values()]
      .filter((a) => !fq || a.address.toLowerCase().includes(fq))
      .sort((a, b) => b.lastHeight - a.lastHeight || b.txs - a.txs);
  }, [recentTxs, addrFilter]);

  const AddrLink = ({ address }: { address: string }) => (
    <button
      type="button"
      className="exp-link mono"
      title={address}
      onClick={() => void inspectAddress(address)}
    >
      {shortId(address, 9, 5)}
    </button>
  );

  const TxLink = ({ txid }: { txid: string }) => (
    <button
      type="button"
      className="exp-link mono"
      title={txid}
      onClick={() => void inspectTxById(txid)}
    >
      {shortId(txid, 10, 6)}
    </button>
  );

  const renderFromTo = (tx: BlockDetailTxItemDto) => {
    const senders = tx.sender_addresses ?? [];
    const recipients = tx.recipient_addresses ?? [];
    return (
      <div className="exp-flow">
        {tx.is_coinbase ? (
          <span className="exp-coinbase-tag">
            <Pickaxe size={12} />
            Coinbase Reward
          </span>
        ) : senders.length === 0 ? (
          <span style={{ color: "var(--muted)" }}>Unknown</span>
        ) : (
          <span className="exp-addr-group">
            <AddrLink address={senders[0]} />
            {senders.length > 1 && <span className="exp-more">+{senders.length - 1}</span>}
          </span>
        )}
        <ArrowRight size={13} style={{ color: "var(--muted)", flex: "none" }} />
        {recipients.length === 0 ? (
          <span className="exp-burn-tag">
            <Flame size={12} />
            Protocol Burn
          </span>
        ) : (
          <span className="exp-addr-group">
            <AddrLink address={recipients[0]} />
            {recipients.length > 1 && <span className="exp-more">+{recipients.length - 1}</span>}
          </span>
        )}
      </div>
    );
  };

  return (
    <div style={{ display: "grid", gap: 16, width: "100%" }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <Blocks size={20} style={{ color: "var(--accent-strong)" }} />
          <h1 style={{ margin: 0 }}>Explorer</h1>
        </div>
        <span style={{ fontSize: 12, color: "var(--muted)" }}>
          Click any Block, TxID, or <code>ut21...</code> address to inspect
        </span>
      </div>

      <form
        style={{ display: "flex", gap: 8, flexWrap: "wrap" }}
        onSubmit={(e) => {
          e.preventDefault();
          void handleSmartSearch(searchText);
        }}
      >
        <label htmlFor="exp-smart-search" style={{ position: "absolute", width: 1, height: 1, overflow: "hidden", clip: "rect(0,0,0,0)" }}>
          Search block height, block ID, transaction ID, or address
        </label>
        <input
          id="exp-smart-search"
          className="upow-input mono"
          style={{ flex: 1, minWidth: 240 }}
          placeholder="Search block height, 96-hex block/tx ID, or ut21... address"
          value={searchText}
          onChange={(e) => setSearchText(e.target.value)}
        />
        <button type="submit" className="upow-btn primary">
          <Search size={14} />
          Inspect
        </button>
        {(searchText || selectedBlock || selectedTx || selectedAddr || txStatusLookup) && (
          <button
            type="button"
            className="upow-btn ghost"
            onClick={() => {
              setSearchText("");
              setSelectedBlock(null);
              setSelectedTx(null);
              setSelectedAddr(null);
              setTxStatusLookup(null);
            }}
          >
            Clear
          </button>
        )}
      </form>

      <div
        className="upow-tab-strip"
        role="tablist"
        aria-label="Explorer sections"
        onKeyDown={(e) => {
          const idx = EXPLORER_TABS.indexOf(tab);
          if (idx < 0) return;
          let nextIdx = -1;
          if (e.key === "ArrowRight") nextIdx = (idx + 1) % EXPLORER_TABS.length;
          else if (e.key === "ArrowLeft") nextIdx = (idx - 1 + EXPLORER_TABS.length) % EXPLORER_TABS.length;
          else if (e.key === "Home") nextIdx = 0;
          else if (e.key === "End") nextIdx = EXPLORER_TABS.length - 1;
          if (nextIdx >= 0) {
            e.preventDefault();
            const nextTab = EXPLORER_TABS[nextIdx];
            setTab(nextTab);
            document.getElementById(`exp-tab-${nextTab}`)?.focus();
          }
        }}
      >
        <button id="exp-tab-blocks" type="button" role="tab" tabIndex={tab === "blocks" ? 0 : -1} aria-controls="exp-panel-blocks" className="upow-tab" aria-selected={tab === "blocks"} onClick={() => setTab("blocks")}>
          <Blocks size={14} />
          Blocks
        </button>
        <button id="exp-tab-transactions" type="button" role="tab" tabIndex={tab === "transactions" ? 0 : -1} aria-controls="exp-panel-transactions" className="upow-tab" aria-selected={tab === "transactions"} onClick={() => setTab("transactions")}>
          <Hash size={14} />
          Transactions
        </button>
        <button id="exp-tab-addresses" type="button" role="tab" tabIndex={tab === "addresses" ? 0 : -1} aria-controls="exp-panel-addresses" className="upow-tab" aria-selected={tab === "addresses"} onClick={() => setTab("addresses")}>
          <Users size={14} />
          Addresses
        </button>
        <button id="exp-tab-mempool" type="button" role="tab" tabIndex={tab === "mempool" ? 0 : -1} aria-controls="exp-panel-mempool" className="upow-tab" aria-selected={tab === "mempool"} onClick={() => setTab("mempool")}>
          <Layers size={14} />
          Mempool
        </button>
      </div>

      {/* Block Tab */}
      {tab === "blocks" && (
        <div id="exp-panel-blocks" role="tabpanel" aria-labelledby="exp-tab-blocks" style={{ display: "grid", gap: 16 }}>
          {selectedBlock && (
            <div className="upow-card" style={{ display: "grid", gap: 14 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <StatusBadge tone="accent">Block</StatusBadge>
                  <strong className="tabular" style={{ fontSize: 16 }}>
                    #{Number(selectedBlock.height ?? 0).toLocaleString("en-US")}
                  </strong>
                  {selectedBlock.timestamp > 0 && (
                    <span style={{ fontSize: 12, color: "var(--muted)", display: "inline-flex", alignItems: "center", gap: 4 }}>
                      <Clock size={12} />
                      {new Date(selectedBlock.timestamp * 1000).toLocaleString()}
                    </span>
                  )}
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  <button
                    type="button"
                    className="upow-btn sm"
                    onClick={() => downloadJson(`block-${String(selectedBlock.height)}.json`, selectedBlock)}
                  >
                    <Download size={13} />
                    Export JSON
                  </button>
                  <button type="button" className="upow-btn sm ghost" onClick={() => setSelectedBlock(null)}>
                    Close
                  </button>
                </div>
              </div>

              <div className="upow-metric-grid">
                <MetricCard label="Height" value={Number(selectedBlock.height).toLocaleString("en-US")} />
                <MetricCard label="Transactions" value={selectedBlock.tx_count ?? 0} />
                <MetricCard label="Size" value={formatBytes(selectedBlock.raw_bytes)} />
                <MetricCard label="Total Fees" value={formatSafeAtomic(selectedBlock.total_fees_atomic, 8)} sub={isValidAtomicDecimal(selectedBlock.total_fees_atomic) ? "UPOW" : "Unavailable"} />
              </div>

              <div className="exp-meta-list">
                <div>
                  <span className="exp-meta-label">Block ID</span>
                  <span className="mono">{selectedBlock.block_id}</span>
                  <button type="button" className="mm-chip-icon-btn" aria-label="Copy block ID" onClick={() => copy(selectedBlock.block_id, "Block ID")}>
                    <Copy size={12} />
                  </button>
                </div>
                <div>
                  <span className="exp-meta-label">Parent ID</span>
                  <button type="button" className="exp-link mono" onClick={() => void inspectBlock(selectedBlock.parent_id)}>
                    {selectedBlock.parent_id}
                  </button>
                </div>
                {isValidAtomicDecimal(selectedBlock.total_burn_atomic) && selectedBlock.total_burn_atomic !== "0" && (
                  <div>
                    <span className="exp-meta-label">Total Burned</span>
                    <span className="tabular" style={{ color: "var(--warn)" }}>
                      {formatSafeAtomic(selectedBlock.total_burn_atomic, 8)} UPOW
                    </span>
                  </div>
                )}
              </div>

              <div className="upow-table-wrap">
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Tx ID</th>
                      <th>Type</th>
                      <th>From → To</th>
                      <th>Amount (UPOW)</th>
                      <th>Fee / Burn</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(selectedBlock.transactions ?? []).slice(blockTxOffset, blockTxOffset + blockTxLimit).map((tx) => (
                      <tr key={tx.txid}>
                        <td><TxLink txid={tx.txid} /></td>
                        <td>
                          <StatusBadge tone={tx.is_coinbase ? "ok" : tx.burn_atomic !== "0" && tx.output_count === 0 ? "warn" : "default"}>
                            {tx.is_coinbase ? "Reward" : tx.burn_atomic !== "0" && tx.output_count === 0 ? "Burn" : "Transfer"}
                          </StatusBadge>
                        </td>
                        <td>{renderFromTo(tx)}</td>
                        <td className="tabular">{formatAtomic(tx.total_output_atomic ?? "0", 6)}</td>
                        <td className="tabular" style={{ color: "var(--muted)", fontSize: 12 }}>
                          {formatAtomic(tx.fee_atomic ?? "0", 8)}
                          {tx.burn_atomic !== "0" ? ` / ${formatAtomic(tx.burn_atomic, 4)} burned` : ""}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
              <PaginationBar
                label="Block transactions"
                offset={blockTxOffset}
                limit={blockTxLimit}
                itemCount={(selectedBlock.transactions ?? []).slice(blockTxOffset, blockTxOffset + blockTxLimit).length}
                total={(selectedBlock.transactions ?? []).length}
                hasPrev={blockTxOffset > 0}
                hasNext={blockTxOffset + blockTxLimit < (selectedBlock.transactions ?? []).length}
                pageSizeOptions={[10, 25, 50, 100]}
                onPageChange={setBlockTxOffset}
                onPageSizeChange={(nextLimit) => {
                  setBlockTxOffset(Math.floor(blockTxOffset / nextLimit) * nextLimit);
                  setBlockTxLimit(nextLimit);
                }}
              />
            </div>
          )}

          <div className="upow-card">
            <div className="upow-table-wrap">
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>Height</th>
                    <th>Time</th>
                    <th>Txs</th>
                    <th>Size</th>
                    <th>Block ID</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredBlocks.slice(blocksOffset, blocksOffset + blocksLimit).map((b) => (
                    <tr key={b.block_id}>
                      <td className="tabular">
                        <button
                          type="button"
                          className="exp-link tabular"
                          onClick={() => void inspectBlock(String(b.height))}
                        >
                          #{b.height.toLocaleString("en-US")}
                        </button>
                      </td>
                      <td className="tabular" style={{ fontSize: 12, color: "var(--muted)" }}>
                        {b.timestamp ? new Date(b.timestamp * 1000).toLocaleTimeString() : "—"}
                      </td>
                      <td className="tabular">{b.tx_count ?? "—"}</td>
                      <td className="tabular">{formatBytes(b.raw_bytes)}</td>
                      <td className="mono">{shortId(b.block_id, 14, 10)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <PaginationBar
              label="Canonical blocks"
              offset={blocksOffset}
              limit={blocksLimit}
              itemCount={filteredBlocks.slice(blocksOffset, blocksOffset + blocksLimit).length}
              total={filteredBlocks.length}
              hasPrev={blocksOffset > 0}
              hasNext={blocksOffset + blocksLimit < filteredBlocks.length}
              pageSizeOptions={[10, 25, 50]}
              onPageChange={setBlocksOffset}
              onPageSizeChange={(nextLimit) => {
                setBlocksOffset(Math.floor(blocksOffset / nextLimit) * nextLimit);
                setBlocksLimit(nextLimit);
              }}
            />
          </div>
        </div>
      )}

      {/* Transactions Tab (Etherscan-style Tx Detail + Recent Txs Table) */}
      {tab === "transactions" && (
        <div id="exp-panel-transactions" role="tabpanel" aria-labelledby="exp-tab-transactions" style={{ display: "grid", gap: 16 }}>
          {selectedTx && (
            <div className="upow-card" style={{ display: "grid", gap: 14 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <button type="button" className="upow-btn sm ghost" onClick={() => setSelectedTx(null)}>
                    <ArrowLeft size={13} />
                    Back
                  </button>
                  <StatusBadge tone={selectedTx.tx.is_coinbase ? "ok" : "accent"}>
                    {selectedTx.tx.is_coinbase ? "Coinbase Reward" : "Confirmed Transfer"}
                  </StatusBadge>
                </div>
                <button
                  type="button"
                  className="exp-link tabular"
                  onClick={() => void inspectBlock(String(selectedTx.height))}
                >
                  Block #{selectedTx.height.toLocaleString("en-US")}
                </button>
              </div>

              <div className="exp-meta-list">
                <div>
                  <span className="exp-meta-label">Tx ID</span>
                  <span className="mono">{selectedTx.tx.txid}</span>
                  <button type="button" className="mm-chip-icon-btn" aria-label="Copy transaction ID" onClick={() => copy(selectedTx.tx.txid, "TxID")}>
                    <Copy size={12} />
                  </button>
                </div>
                <div>
                  <span className="exp-meta-label">Timestamp</span>
                  <span className="tabular">{selectedTx.timestamp ? new Date(selectedTx.timestamp * 1000).toLocaleString() : "—"}</span>
                </div>
              </div>

              <div className="upow-metric-grid">
                <MetricCard label="Total Output" value={formatSafeAtomic(selectedTx.tx.total_output_atomic, 8)} sub="UPOW" tone="ok" />
                <MetricCard label="Fee" value={formatSafeAtomic(selectedTx.tx.fee_atomic, 8)} sub="UPOW" />
                <MetricCard label="Burned" value={formatSafeAtomic(selectedTx.tx.burn_atomic, 8)} sub="UPOW" tone={selectedTx.tx.burn_atomic !== "0" ? "warn" : undefined} />
                <MetricCard label="Inputs / Outputs" value={`${selectedTx.tx.input_count ?? "—"} / ${selectedTx.tx.output_count}`} />
              </div>

              <div className="desk-two-col">
                <div className="kv-box" style={{ display: "grid", gap: 8 }}>
                  <div className="kv-box-label">From (Senders)</div>
                  {selectedTx.tx.is_coinbase ? (
                    <div className="exp-coinbase-tag" style={{ justifySelf: "start" }}>
                      <Pickaxe size={13} />
                      Coinbase — Newly Minted Block Reward + Fees
                    </div>
                  ) : (selectedTx.tx.sender_addresses ?? []).length === 0 ? (
                    <span style={{ fontSize: 13, color: "var(--muted)" }}>No sender addresses exposed</span>
                  ) : (
                    (selectedTx.tx.sender_addresses ?? []).map((s, i) => (
                      <div key={`${s}-${i}`} style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <button type="button" className="exp-link mono" onClick={() => void inspectAddress(s)}>
                          {s}
                        </button>
                        <button type="button" className="mm-chip-icon-btn" aria-label={`Copy sender address ${i + 1}`} onClick={() => copy(s, "Address")}>
                          <Copy size={11} />
                        </button>
                      </div>
                    ))
                  )}
                </div>

                <div className="kv-box" style={{ display: "grid", gap: 8 }}>
                  <div className="kv-box-label">To (Outputs)</div>
                  {(selectedTx.tx.outputs ?? []).length > 0 ? (
                    (selectedTx.tx.outputs ?? []).map((o, i) => (
                      <div key={`${o.address}-${i}`} className="exp-output-row">
                        <button type="button" className="exp-link mono" onClick={() => void inspectAddress(o.address)}>
                          {shortId(o.address, 14, 8)}
                        </button>
                        <strong className="tabular" style={{ color: "var(--ok)" }}>
                          {formatAtomic(o.amount_atomic, 8)} UPOW
                        </strong>
                      </div>
                    ))
                  ) : (selectedTx.tx.recipient_addresses ?? []).length > 0 ? (
                    (selectedTx.tx.recipient_addresses ?? []).map((r, i) => (
                      <button key={`${r}-${i}`} type="button" className="exp-link mono" style={{ justifySelf: "start" }} onClick={() => void inspectAddress(r)}>
                        {r}
                      </button>
                    ))
                  ) : (
                    <div className="exp-burn-tag" style={{ justifySelf: "start" }}>
                      <Flame size={13} />
                      Protocol Burn (no recipient outputs)
                    </div>
                  )}
                </div>
              </div>
            </div>
          )}

          {txStatusLookup && (
            <div className="upow-card" style={{ display: "grid", gap: 10 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <strong style={{ fontSize: 15 }}>Transaction Status Lookup</strong>
                <button type="button" className="upow-btn sm ghost" onClick={() => setTxStatusLookup(null)}>Close</button>
              </div>
              <pre className="mono" style={{ margin: 0, fontSize: 12, overflowX: "auto", background: "var(--surface-2)", padding: 12, borderRadius: 8 }}>
                {JSON.stringify(txStatusLookup, null, 2)}
              </pre>
            </div>
          )}

          <div className="upow-card">
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
              <strong style={{ fontSize: 14 }}>Recent Transactions (Latest 10 Blocks)</strong>
              {recentTxsLoading && <span className="wallet-sync-pill">Loading…</span>}
            </div>
            {recentTxs.length === 0 ? (
              <div style={{ fontSize: 13, color: "var(--muted)" }}>
                {recentTxsLoading ? "Loading transactions from connected node…" : "No recent transactions available."}
              </div>
            ) : (
              <div className="upow-table-wrap">
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Tx ID</th>
                      <th>Block</th>
                      <th>Type</th>
                      <th>From → To</th>
                      <th>Amount (UPOW)</th>
                      <th>Fee</th>
                    </tr>
                  </thead>
                  <tbody>
                    {recentTxs.slice(txsOffset, txsOffset + txsLimit).map((r) => (
                      <tr key={r.tx.txid}>
                        <td><TxLink txid={r.tx.txid} /></td>
                        <td className="tabular">
                          <button type="button" className="exp-link tabular" onClick={() => void inspectBlock(String(r.height))}>
                            #{r.height.toLocaleString("en-US")}
                          </button>
                        </td>
                        <td>
                          <StatusBadge tone={r.tx.is_coinbase ? "ok" : "default"}>
                            {r.tx.is_coinbase ? "Reward" : "Transfer"}
                          </StatusBadge>
                        </td>
                        <td>{renderFromTo(r.tx)}</td>
                        <td className="tabular">{formatAtomic(r.tx.total_output_atomic ?? "0", 6)}</td>
                        <td className="tabular" style={{ color: "var(--muted)" }}>{formatAtomic(r.tx.fee_atomic ?? "0", 8)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            <PaginationBar
              label="Recent transactions"
              offset={txsOffset}
              limit={txsLimit}
              itemCount={recentTxs.slice(txsOffset, txsOffset + txsLimit).length}
              total={recentTxs.length}
              hasPrev={txsOffset > 0}
              hasNext={txsOffset + txsLimit < recentTxs.length}
              pageSizeOptions={[10, 25, 50, 100]}
              onPageChange={setTxsOffset}
              onPageSizeChange={(nextLimit) => {
                setTxsOffset(Math.floor(txsOffset / nextLimit) * nextLimit);
                setTxsLimit(nextLimit);
              }}
            />
          </div>
        </div>
      )}

      {/* Addresses Tab (Etherscan-style Account Detail + Active Addresses List) */}
      {tab === "addresses" && (
        <div id="exp-panel-addresses" role="tabpanel" aria-labelledby="exp-tab-addresses" style={{ display: "grid", gap: 16 }}>
          {selectedAddr && (
            <div className="upow-card" style={{ display: "grid", gap: 14 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
                  <button type="button" className="upow-btn sm ghost" onClick={() => setSelectedAddr(null)}>
                    <ArrowLeft size={13} />
                    Back
                  </button>
                  <Wallet size={18} style={{ color: "var(--accent-strong)", flex: "none" }} />
                  <span className="mono" style={{ fontSize: 12.5, overflowWrap: "anywhere" }}>{selectedAddr}</span>
                  <button type="button" className="mm-chip-icon-btn" aria-label="Copy inspected address" onClick={() => copy(selectedAddr, "Address")}>
                    <Copy size={12} />
                  </button>
                </div>
                {addrLoading && <span className="wallet-sync-pill">Loading…</span>}
              </div>

              {addrErr && (
                <div style={{ color: "var(--bad)", fontSize: 13 }}>{addrErr}</div>
              )}

              {addrBalance && (
                <div className="upow-metric-grid">
                  <MetricCard label="Confirmed Balance" value={formatAtomic(addrBalance.total_confirmed_atomic, 8)} sub="UPOW" tone="ok" />
                  <MetricCard label="Available to Spend" value={formatAtomic(addrBalance.mature_spendable_atomic, 8)} sub="UPOW" />
                  <MetricCard label="Immature Coinbase" value={formatAtomic(addrBalance.immature_coinbase_atomic, 8)} sub="100-block lock" />
                  <MetricCard label="UTXO Count" value={addrBalance.utxo_count} />
                </div>
              )}

              <div>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8, marginBottom: 8 }}>
                  <strong style={{ fontSize: 13.5 }}>Account Transactions</strong>
                  <div className="wallet-range-pills" role="tablist" aria-label="Activity direction">
                    {(["all", "incoming", "outgoing", "reward"] as const).map((dir) => (
                      <button
                        key={dir}
                        type="button"
                        role="tab"
                        aria-selected={addrActivityDirection === dir}
                        className={`wallet-range-btn${addrActivityDirection === dir ? " active" : ""}`}
                        onClick={() => {
                          setAddrActivityDirection(dir);
                          setAddrActivityOffset(0);
                          void loadAddressActivity(selectedAddr, dir, 0);
                        }}
                      >
                        {dir === "all" ? "All" : dir === "incoming" ? "In" : dir === "outgoing" ? "Out" : "Rewards"}
                      </button>
                    ))}
                  </div>
                </div>
                {addrActivity.length === 0 ? (
                  <div style={{ fontSize: 13, color: "var(--muted)" }}>
                    {addrLoading ? "Fetching account activity…" : "No indexed transactions returned for this address."}
                  </div>
                ) : (
                  <div className="upow-table-wrap">
                    <table className="upow-table">
                      <thead>
                        <tr>
                          <th>Type</th>
                          <th>Tx ID</th>
                          <th>Block</th>
                          <th>Net Amount</th>
                          <th>Fee / Burn</th>
                          <th>Confs</th>
                        </tr>
                      </thead>
                      <tbody>
                        {addrActivity.map((it, idx) => {
                          const net = String(it.net_atomic ?? "0");
                          const isNeg = net.startsWith("-");
                          const kind = String(it.kind ?? "transfer");
                          return (
                            <tr key={`${it.txid ?? idx}-${idx}`}>
                              <td>
                                <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                                  {kind === "reward" ? (
                                    <Pickaxe size={13} style={{ color: "var(--ok)" }} />
                                  ) : isNeg ? (
                                    <ArrowUpRight size={13} style={{ color: "var(--bad)" }} />
                                  ) : (
                                    <ArrowDownLeft size={13} style={{ color: "var(--ok)" }} />
                                  )}
                                  {kind}
                                </span>
                              </td>
                              <td>{it.txid ? <TxLink txid={it.txid} /> : "—"}</td>
                              <td className="tabular">
                                {it.height ? (
                                  <button type="button" className="exp-link tabular" onClick={() => void inspectBlock(String(it.height))}>
                                    #{it.height.toLocaleString("en-US")}
                                  </button>
                                ) : "—"}
                              </td>
                              <td className="tabular" style={{ color: isNeg ? "var(--bad)" : "var(--ok)", fontWeight: 600 }}>
                                {isNeg ? "" : "+"}{formatAtomic(net, 6)} UPOW
                              </td>
                              <td className="tabular" style={{ fontSize: 12, color: "var(--muted)" }}>
                                {formatAtomic(String(it.fee_atomic ?? "0"), 8)}
                                {it.burn_atomic && it.burn_atomic !== "0" ? ` / ${formatAtomic(it.burn_atomic, 4)} burn` : ""}
                              </td>
                              <td className="tabular">{it.confirmations ?? 0}</td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
                <PaginationBar
                  label="Account activity"
                  offset={addrActivityOffset}
                  limit={50}
                  itemCount={addrActivity.length}
                  total={null}
                  hasPrev={addrActivityOffset > 0}
                  hasNext={addrActivityNextOffset !== null}
                  busy={addrLoading}
                  partialNote="Cursor-paged from node owner activity."
                  onPageChange={(nextOff) => {
                    setAddrActivityOffset(nextOff);
                    if (selectedAddr) void loadAddressActivity(selectedAddr, addrActivityDirection, nextOff);
                  }}
                />
              </div>
            </div>
          )}

          <div className="upow-card" style={{ display: "grid", gap: 12 }}>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <label htmlFor="exp-addr-filter" style={{ position: "absolute", width: 1, height: 1, overflow: "hidden", clip: "rect(0,0,0,0)" }}>
                Filter or paste address to inspect
              </label>
              <input
                id="exp-addr-filter"
                className="upow-input mono"
                style={{ flex: 1, minWidth: 220 }}
                placeholder="Filter or paste any ut21... address to inspect"
                value={addrFilter}
                onChange={(e) => setAddrFilter(e.target.value)}
              />
              <button
                type="button"
                className="upow-btn primary"
                onClick={() => void inspectAddress(addrFilter)}
              >
                <Search size={14} />
                Open Account
              </button>
            </div>

            {activeAddresses.length === 0 ? (
              <div style={{ fontSize: 13, color: "var(--muted)" }}>
                {recentTxsLoading ? "Scanning recent blocks for active addresses…" : "Paste any ut21... address above to view its full balance and transaction history."}
              </div>
            ) : (
              <div className="upow-table-wrap">
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Address</th>
                      <th>Recent Txs</th>
                      <th>Blocks Mined</th>
                      <th>Last Seen Block</th>
                    </tr>
                  </thead>
                  <tbody>
                    {activeAddresses.slice(addrsOffset, addrsOffset + addrsLimit).map((a) => (
                      <tr key={a.address}>
                        <td><AddrLink address={a.address} /></td>
                        <td className="tabular">{a.txs}</td>
                        <td className="tabular">{a.mined}</td>
                        <td className="tabular">
                          <button type="button" className="exp-link tabular" onClick={() => void inspectBlock(String(a.lastHeight))}>
                            #{a.lastHeight.toLocaleString("en-US")}
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            <PaginationBar
              label="Active addresses"
              offset={addrsOffset}
              limit={addrsLimit}
              itemCount={activeAddresses.slice(addrsOffset, addrsOffset + addrsLimit).length}
              total={activeAddresses.length}
              hasPrev={addrsOffset > 0}
              hasNext={addrsOffset + addrsLimit < activeAddresses.length}
              pageSizeOptions={[10, 25, 50]}
              onPageChange={setAddrsOffset}
              onPageSizeChange={(nextLimit) => {
                setAddrsOffset(Math.floor(addrsOffset / nextLimit) * nextLimit);
                setAddrsLimit(nextLimit);
              }}
            />
          </div>
        </div>
      )}

      {/* Mempool Tab */}
      {tab === "mempool" && (
        <div id="exp-panel-mempool" role="tabpanel" aria-labelledby="exp-tab-mempool" className="upow-card">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
            <strong style={{ fontSize: 14 }}>Pending Transactions ({mempool?.total ?? 0})</strong>
          </div>
          {(mempool?.items ?? []).length === 0 ? (
            <div style={{ color: "var(--muted)", fontSize: 13 }}>
              No pending transactions in the local mempool right now.
            </div>
          ) : (
            <div className="upow-table-wrap">
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>Transaction ID</th>
                    <th>Size</th>
                    <th>Fee (UPOW)</th>
                    <th>Burn (UPOW)</th>
                    <th>Status</th>
                  </tr>
                </thead>
                <tbody>
                  {(mempool?.items ?? []).map((tx) => (
                    <tr key={tx.txid}>
                      <td><TxLink txid={tx.txid} /></td>
                      <td className="tabular">{formatBytes(tx.raw_bytes)}</td>
                      <td className="tabular">{formatAtomic(tx.fee_atomic, 8)}</td>
                      <td className="tabular">{formatAtomic(tx.burn_atomic, 8)}</td>
                      <td><StatusBadge tone="warn">Pending</StatusBadge></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {mempool && (
            <PaginationBar
              label="Mempool transactions"
              offset={mempoolOffset}
              limit={mempoolLimit}
              itemCount={(mempool.items ?? []).length}
              total={mempool.total}
              hasPrev={mempoolOffset > 0}
              hasNext={mempoolOffset + mempoolLimit < mempool.total}
              pageSizeOptions={[10, 25, 50]}
              onPageChange={setMempoolOffset}
              onPageSizeChange={(nextLimit) => {
                setMempoolOffset(Math.floor(mempoolOffset / nextLimit) * nextLimit);
                setMempoolLimit(nextLimit);
              }}
            />
          )}
        </div>
      )}
    </div>
  );
}
