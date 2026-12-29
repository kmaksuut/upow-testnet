import React, { useEffect, useMemo, useState } from "react";
import { formatAtomic, formatBytes } from "@upow/network-model";
import { Copy, Download, MetricCard, Search, StatusBadge, type ToastTone } from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import type { MempoolTxsPageDto, RecentBlockSummary } from "../lib/types";

type ExplorerTab = "blocks" | "transactions" | "addresses" | "mempool";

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
  const [selectedBlock, setSelectedBlock] = useState<Record<string, unknown> | null>(null);
  const [mempool, setMempool] = useState<MempoolTxsPageDto | null>(null);
  const [addrFilter, setAddrFilter] = useState("");
  const [addrTab, setAddrTab] = useState<"balances" | "blocks" | "transfers">("balances");

  useEffect(() => {
    if (initialQuery) {
      setSearchText(initialQuery);
      void inspectBlock(initialQuery);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialQuery]);

  useEffect(() => {
    if (tab === "mempool") {
      callBackend<MempoolTxsPageDto>("fetch_mempool_txs", { offset: 0, limit: 25 })
        .then(setMempool)
        .catch(() => setMempool({ total: 0, offset: 0, limit: 25, items: [] }));
    }
  }, [tab]);

  const inspectBlock = async (ref: string) => {
    const clean = ref.trim();
    if (!clean) return;
    try {
      let blockId = clean;
      if (/^\d+$/.test(clean)) {
        const hdr = await callBackend<{ block_id: string }>("fetch_header", { heightOrId: clean });
        blockId = hdr.block_id;
      }
      const det = await callBackend<Record<string, unknown>>("fetch_chain_block_detail", { blockId });
      setSelectedBlock(det);
      setTab("blocks");
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const filteredBlocks = useMemo(() => {
    const fq = searchText.trim().toLowerCase();
    if (!fq) return blocks;
    return blocks.filter(
      (b) => String(b.height).includes(fq) || b.block_id.toLowerCase().includes(fq)
    );
  }, [blocks, searchText]);

  const activeChips: Array<{ label: string; clear: () => void }> = [];
  if (searchText.trim()) activeChips.push({ label: `Search: ${searchText.trim()}`, clear: () => setSearchText("") });
  if (addrFilter.trim() && tab === "addresses") activeChips.push({ label: `Address: ${addrFilter.trim()}`, clear: () => setAddrFilter("") });

  return (
    <div>
      <h1>Explorer</h1>
      <form
        style={{ display: "flex", gap: 8, marginBottom: 12, flexWrap: "wrap" }}
        onSubmit={(e) => {
          e.preventDefault();
          void inspectBlock(searchText);
        }}
      >
        <input
          className="upow-input mono"
          style={{ flex: 1, minWidth: 220 }}
          placeholder="Search block height or block ID"
          value={searchText}
          onChange={(e) => setSearchText(e.target.value)}
        />
        <button type="submit" className="upow-btn primary">
          <Search size={14} />
          Inspect
        </button>
        {(searchText || selectedBlock || addrFilter) && (
          <button
            type="button"
            className="upow-btn ghost"
            onClick={() => {
              setSearchText("");
              setSelectedBlock(null);
              setAddrFilter("");
            }}
          >
            Clear Filters
          </button>
        )}
      </form>

      {activeChips.length > 0 && (
        <div className="upow-chip-row" style={{ marginBottom: 12 }}>
          {activeChips.map((c) => (
            <span key={c.label} className="upow-chip">
              {c.label}
              <button type="button" aria-label={`Remove ${c.label}`} onClick={c.clear}>×</button>
            </span>
          ))}
        </div>
      )}

      <div className="upow-tab-strip" role="tablist" aria-label="Explorer sections" style={{ marginBottom: 14 }}>
        <button type="button" role="tab" className="upow-tab" aria-selected={tab === "blocks"} onClick={() => setTab("blocks")}>
          Blocks
        </button>
        <button type="button" role="tab" className="upow-tab" aria-selected={tab === "transactions"} onClick={() => setTab("transactions")}>
          Transactions
        </button>
        <button type="button" role="tab" className="upow-tab" aria-selected={tab === "addresses"} onClick={() => setTab("addresses")}>
          Addresses
        </button>
        <button type="button" role="tab" className="upow-tab" aria-selected={tab === "mempool"} onClick={() => setTab("mempool")}>
          Mempool
        </button>
      </div>

      {tab === "blocks" && (
        <div style={{ display: "grid", gap: 16 }}>
          {selectedBlock && (
            <div className="upow-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 12 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <StatusBadge tone="accent">Block</StatusBadge>
                  <strong className="tabular">#{Number(selectedBlock.height ?? 0).toLocaleString("en-US")}</strong>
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
              <div className="upow-metric-grid" style={{ marginBottom: 12 }}>
                <MetricCard label="Height" value={String(selectedBlock.height ?? "—")} />
                <MetricCard label="Transactions" value={String(selectedBlock.tx_count ?? 0)} />
                <MetricCard label="Size" value={formatBytes(Number(selectedBlock.raw_bytes ?? 0))} />
                <MetricCard label="Total Fees" value={formatAtomic(String(selectedBlock.total_fees_atomic ?? "0"), 8)} sub="UPOW" />
              </div>
              <div style={{ fontSize: 12.5, display: "grid", gap: 5, marginBottom: 12 }}>
                <div>
                  <span style={{ color: "var(--muted)" }}>Block ID: </span>
                  <span className="mono">{String(selectedBlock.block_id ?? "")}</span>{" "}
                  <button
                    type="button"
                    className="upow-btn sm ghost"
                    style={{ minHeight: 20, padding: "0 4px" }}
                    onClick={() => {
                      void navigator.clipboard?.writeText(String(selectedBlock.block_id ?? ""));
                      onNotify("ok", "Block ID copied");
                    }}
                  >
                    <Copy size={12} />
                  </button>
                </div>
                <div>
                  <span style={{ color: "var(--muted)" }}>Parent ID: </span>
                  <span className="mono">{String(selectedBlock.parent_id ?? "")}</span>
                </div>
              </div>
              <div className="upow-table-wrap">
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Tx ID</th>
                      <th>Type</th>
                      <th>Inputs</th>
                      <th>Outputs</th>
                      <th>Fee</th>
                      <th>Burn</th>
                    </tr>
                  </thead>
                  <tbody>
                    {((selectedBlock.transactions as Array<Record<string, unknown>>) ?? []).map((tx) => (
                      <tr key={String(tx.txid)}>
                        <td className="mono">{String(tx.txid).slice(0, 12)}…{String(tx.txid).slice(-6)}</td>
                        <td>
                          <StatusBadge tone={tx.is_coinbase ? "ok" : "default"}>
                            {tx.is_coinbase ? "Reward" : "Transfer"}
                          </StatusBadge>
                        </td>
                        <td className="tabular">{String(tx.input_count ?? 0)}</td>
                        <td className="tabular">{String(tx.output_count ?? 0)}</td>
                        <td className="tabular">{formatAtomic(String(tx.fee_atomic ?? "0"), 8)}</td>
                        <td className="tabular">{formatAtomic(String(tx.burn_atomic ?? "0"), 8)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          <div className="upow-card">
            <div className="upow-table-wrap">
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>Height</th>
                    <th>Txs</th>
                    <th>Size</th>
                    <th>Block ID</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredBlocks.map((b) => (
                    <tr key={b.block_id}>
                      <td className="tabular">
                        <button
                          type="button"
                          className="upow-btn sm ghost"
                          style={{ minHeight: 24, padding: "2px 4px", color: "var(--accent-strong)" }}
                          onClick={() => void inspectBlock(String(b.height))}
                        >
                          #{b.height.toLocaleString("en-US")}
                        </button>
                      </td>
                      <td className="tabular">{b.tx_count ?? "—"}</td>
                      <td className="tabular">{formatBytes(b.raw_bytes)}</td>
                      <td className="mono">{b.block_id.slice(0, 12)}…{b.block_id.slice(-8)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {tab === "transactions" && (
        <div className="upow-card">
          <div style={{ fontSize: 13, color: "var(--muted)" }}>
            Select a block in the <strong>Blocks</strong> tab to inspect its verified transactions in structured readable form without raw JSON dumps.
          </div>
        </div>
      )}

      {tab === "addresses" && (
        <div className="upow-card">
          <div className="upow-tab-strip" role="tablist" style={{ marginBottom: 12 }}>
            <button type="button" role="tab" className="upow-tab" aria-selected={addrTab === "balances"} onClick={() => setAddrTab("balances")}>
              Balances
            </button>
            <button type="button" role="tab" className="upow-tab" aria-selected={addrTab === "blocks"} onClick={() => setAddrTab("blocks")}>
              Blocks Mined
            </button>
            <button type="button" role="tab" className="upow-tab" aria-selected={addrTab === "transfers"} onClick={() => setAddrTab("transfers")}>
              Outgoing Transfers
            </button>
          </div>
          <input
            className="upow-input mono"
            style={{ marginBottom: 12 }}
            placeholder="Filter addresses (ut21...)"
            value={addrFilter}
            onChange={(e) => setAddrFilter(e.target.value)}
          />
          <div style={{ fontSize: 13, color: "var(--muted)" }}>
            Local snapshot rankings require the Explorer archive index. For full public 3-tab rankings (Balances, Blocks Mined, Outgoing Transfers), view <strong>/addresses</strong> in the Web Explorer.
          </div>
        </div>
      )}

      {tab === "mempool" && (
        <div className="upow-card">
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
                      <td className="mono">{tx.txid.slice(0, 12)}…{tx.txid.slice(-8)}</td>
                      <td className="tabular">{formatBytes(tx.raw_bytes)}</td>
                      <td className="tabular">{formatAtomic(tx.fee_atomic, 8)}</td>
                      <td className="tabular">{formatAtomic(tx.burn_atomic, 8)}</td>
                      <td>
                        <StatusBadge tone="warn">Pending</StatusBadge>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
