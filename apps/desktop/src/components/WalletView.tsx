import React, { useCallback, useEffect, useState } from "react";
import { formatAtomic } from "@upow/network-model";
import {
  AddressCard,
  BalanceLineChart,
  ConfirmDialog,
  Copy,
  MetricCard,
  StatusBadge,
  type BalanceRange,
  type ToastTone,
} from "@upow/ui";
import { callBackend } from "../lib/tauriBridge";
import type {
  AccountSigningCapabilityDto,
  BalanceHistoryDto,
  ContactEntry,
  WalletAccount,
  WalletBalanceDto,
  WalletSubTab,
} from "../lib/types";

interface MaxTransferEstimateDto {
  max_amount_atomic: string | number;
  fee_atomic: string | number;
  estimated_frame_bytes: number;
  selected_input_count: number;
  spendable_total_atomic: string | number;
  consolidation_helpful: boolean;
  capped_by_tx_limit: boolean;
}

interface SimulationReportDto {
  eligible: boolean;
  inputs_count: number;
  outputs_count: number;
  estimated_frame_bytes: number;
  min_fee_atomic: string | number;
  fee_atomic: string | number;
  warnings: string[];
  blockers: string[];
}

export function WalletView({
  activeAcct,
  balance,
  contacts,
  tipHeight,
  mempoolTxCount,
  onRefreshWallet,
  onNotify,
}: {
  activeAcct: WalletAccount | null;
  balance: WalletBalanceDto | null;
  contacts: ContactEntry[];
  tipHeight?: string;
  mempoolTxCount?: number;
  onRefreshWallet: () => void;
  onNotify: (tone: ToastTone, msg: string) => void;
}) {
  const [subTab, setSubTab] = useState<WalletSubTab>("history");
  const [range, setRange] = useState<BalanceRange>("1M");
  const [history, setHistory] = useState<BalanceHistoryDto | null>(null);
  const [historyError, setHistoryError] = useState<string>("");
  const [cap, setCap] = useState<AccountSigningCapabilityDto | null>(null);

  const [sendTo, setSendTo] = useState("");
  const [sendAmount, setSendAmount] = useState("");
  const [sendPass, setSendPass] = useState("");
  const [multiRows, setMultiRows] = useState<Array<{ addr: string; amt: string }>>([{ addr: "", amt: "" }]);
  const [burnAmount, setBurnAmount] = useState("");
  const [burnConfirmOpen, setBurnConfirmOpen] = useState(false);

  const [previewSummary, setPreviewSummary] = useState<Record<string, unknown> | null>(null);
  const [previewJson, setPreviewJson] = useState("");
  const [previewKind, setPreviewKind] = useState<"send" | "multi" | "burn" | null>(null);
  const [simReport, setSimReport] = useState<SimulationReportDto | null>(null);
  const [maxEstimate, setMaxEstimate] = useState<MaxTransferEstimateDto | null>(null);
  const [signingBusy, setSigningBusy] = useState(false);

  const [contactLabel, setContactLabel] = useState("");
  const [contactAddr, setContactAddr] = useState("");
  const [editingContactId, setEditingContactId] = useState<string | null>(null);

  const clearDraft = useCallback(() => {
    setPreviewJson("");
    setPreviewSummary(null);
    setPreviewKind(null);
    setSimReport(null);
    setSendPass("");
  }, []);

  const loadAccountMeta = useCallback(async () => {
    if (!activeAcct) {
      setHistory(null);
      setCap(null);
      return;
    }
    try {
      const c = await callBackend<AccountSigningCapabilityDto>("get_account_signing_capability", {
        accountId: activeAcct.id,
      });
      setCap(c);
    } catch {
      setCap(null);
    }
    try {
      const h = await callBackend<BalanceHistoryDto>("fetch_wallet_balance_history", {
        address: activeAcct.address,
        accountId: activeAcct.id,
        range,
      });
      setHistory(h);
      setHistoryError("");
    } catch (e) {
      setHistoryError(String(e));
    }
  }, [activeAcct, range, balance?.utxo_count, balance?.total_confirmed_atomic, tipHeight, mempoolTxCount]);

  // Clear history only when switching wallet accounts so background polls never flicker the chart.
  useEffect(() => {
    setHistory(null);
    setHistoryError("");
    setMaxEstimate(null);
    clearDraft();
  }, [activeAcct?.id, clearDraft]);

  // Isolate transfer drafts per sub-tab so Send / Multi-send / Burn previews never bleed across tabs.
  useEffect(() => {
    clearDraft();
  }, [subTab, clearDraft]);

  useEffect(() => {
    void loadAccountMeta();
  }, [loadAccountMeta]);

  useEffect(() => {
    if (!activeAcct || subTab !== "send") {
      return;
    }
    let cancelled = false;
    callBackend<MaxTransferEstimateDto>("compute_max_transfer", {
      senderAddress: activeAcct.address,
      intent: "send",
    })
      .then((res) => {
        if (!cancelled) setMaxEstimate(res);
      })
      .catch(() => {
        if (!cancelled) setMaxEstimate(null);
      });
    return () => {
      cancelled = true;
    };
  }, [activeAcct, subTab, balance?.utxo_count, balance?.mature_spendable_atomic]);

  if (!activeAcct) {
    return (
      <div className="upow-card">
        <h2 style={{ marginTop: 0 }}>No wallet selected</h2>
        <p style={{ color: "var(--muted)", fontSize: 13 }}>
          Click the <strong>+</strong> button in the top wallet tab bar to create your first local encrypted wallet.
        </p>
      </div>
    );
  }

  const requiresPassphrase = cap?.requires_passphrase ?? !activeAcct.auto_unlocked;
  const isWatchOnly = cap?.watch_only ?? Boolean(activeAcct.watch_only);

  const handleComputeMax = async (intent: "send" | "burn") => {
    try {
      const res = await callBackend<MaxTransferEstimateDto>("compute_max_transfer", {
        senderAddress: activeAcct.address,
        intent,
      });
      if (intent === "send") setMaxEstimate(res);
      const val = formatAtomic(String(res.max_amount_atomic), 8).replace(/,/g, "");
      if (intent === "burn") setBurnAmount(val);
      else setSendAmount(val);
      const extra = res.capped_by_tx_limit
        ? ` — capped at ${res.selected_input_count} inputs per tx`
        : "";
      onNotify("info", `Max (${intent}): ${val} UPOW (fee ${String(res.fee_atomic)} uni${extra})`);
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const handlePrepareSend = async (overrideTo?: string, overrideAmount?: string) => {
    const recipient = (overrideTo ?? sendTo).trim();
    const amount = (overrideAmount ?? sendAmount).trim();
    try {
      const res = await callBackend<{ plan_json: string; fee_atomic: string; send_amount_atomic: string; change_amount_atomic: string; input_count: number }>(
        "prepare_unsigned_plan",
        {
          senderAddress: activeAcct.address,
          recipientAddress: recipient,
          amount,
          fee: "auto",
          burn: "0",
          outPlanPath: null,
        }
      );
      setPreviewJson(res.plan_json);
      setPreviewKind("send");
      setPreviewSummary({
        recipient,
        send_atomic: res.send_amount_atomic,
        fee_atomic: res.fee_atomic,
        burn_atomic: "0",
        change_atomic: res.change_amount_atomic,
        input_count: res.input_count,
      });
      const sim = await callBackend<SimulationReportDto>("simulate_transfer_plan", {
        senderAddress: activeAcct.address,
        planJson: res.plan_json,
      });
      setSimReport(sim);
      if (sim.eligible) {
        onNotify("ok", `Transfer draft prepared (${res.input_count} input${res.input_count === 1 ? "" : "s"}, fee ${res.fee_atomic} uni).`);
      } else {
        onNotify("warn", sim.blockers.join("; ") || "Local simulation reported blockers.");
      }
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const handleConsolidateUtxos = async () => {
    if (!maxEstimate || isWatchOnly) return;
    const val = formatAtomic(String(maxEstimate.max_amount_atomic), 8).replace(/,/g, "");
    setSendTo(activeAcct.address);
    setSendAmount(val);
    await handlePrepareSend(activeAcct.address, val);
  };

  const handlePrepareMulti = async () => {
    try {
      const rows = multiRows
        .filter((r) => r.addr.trim() && r.amt.trim())
        .map((r) => [r.addr.trim(), r.amt.trim()]);
      const plan = await callBackend<Record<string, unknown>>("prepare_multi_send_plan", {
        senderAddress: activeAcct.address,
        recipients: rows,
        locale: "en",
      });
      const json = JSON.stringify(plan, null, 2);
      const outputs = Array.isArray(plan.outputs) ? (plan.outputs as Array<Record<string, unknown>>) : [];
      const totalSend =
        outputs.length > 0
          ? outputs
              .reduce((acc, o) => {
                const raw = String(o.amount ?? "0").trim();
                return /^\d+$/.test(raw) ? acc + BigInt(raw) : acc;
              }, 0n)
              .toString()
          : String(plan.send_amount ?? "0");
      setPreviewJson(json);
      setPreviewKind("multi");
      setPreviewSummary({
        recipient: `${rows.length} recipients`,
        send_atomic: totalSend,
        fee_atomic: String(plan.fee ?? "0"),
        burn_atomic: "0",
        change_atomic: String(plan.change_amount ?? "0"),
        input_count: Array.isArray(plan.inputs) ? plan.inputs.length : 0,
      });
      const sim = await callBackend<SimulationReportDto>("simulate_transfer_plan", {
        senderAddress: activeAcct.address,
        planJson: json,
      });
      setSimReport(sim);
      if (sim.eligible) {
        onNotify("ok", "Multi-send plan prepared and simulated locally.");
      } else {
        onNotify("warn", sim.blockers.join("; ") || "Local simulation reported blockers.");
      }
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const handlePrepareBurn = async () => {
    try {
      const plan = await callBackend<Record<string, unknown>>("prepare_burn_plan", {
        senderAddress: activeAcct.address,
        burnAmount: burnAmount.trim(),
        locale: "en",
      });
      const json = JSON.stringify(plan, null, 2);
      setPreviewJson(json);
      setPreviewKind("burn");
      setPreviewSummary({
        recipient: "Protocol Burn (permanent)",
        send_atomic: "0",
        fee_atomic: String(plan.fee ?? "0"),
        burn_atomic: String(plan.burn ?? "0"),
        change_atomic: String(plan.change_amount ?? "0"),
        input_count: Array.isArray(plan.inputs) ? plan.inputs.length : 0,
      });
      const sim = await callBackend<SimulationReportDto>("simulate_transfer_plan", {
        senderAddress: activeAcct.address,
        planJson: json,
      });
      setSimReport(sim);
      setBurnConfirmOpen(true);
    } catch (e) {
      onNotify("bad", String(e));
    }
  };

  const handleSignSubmit = async () => {
    if (!previewJson) {
      onNotify("warn", "Prepare a transfer plan first.");
      return;
    }
    if (isWatchOnly) {
      onNotify("bad", "Watch-only wallets cannot sign transactions.");
      return;
    }
    // DESK-12 FIX: Only require passphrase when native capability explicitly requires it!
    if (requiresPassphrase && !sendPass) {
      onNotify("warn", "Enter the password for this protected wallet.");
      return;
    }
    setSigningBusy(true);
    try {
      const res = await callBackend<Record<string, unknown>>("sign_and_submit_bound_plan", {
        expectedPlanJson: previewJson,
        passphrase: requiresPassphrase ? sendPass : null,
        accountId: activeAcct.id,
      });
      const status = String(res.status ?? "");
      if (status === "rejected") {
        onNotify("bad", String(res.message ?? "Transaction rejected by node."));
        return;
      }
      if (status === "ambiguous_timeout") {
        onNotify("warn", String(res.message ?? "Submission timed out — check history before retrying."));
      } else {
        onNotify("ok", `Broadcast to mempool: ${String(res.txid ?? status ?? "accepted")}`);
        if (previewKind === "send" && sendTo.trim() === activeAcct.address) {
          setSendTo("");
          setSendAmount("");
        }
      }
      clearDraft();
      setBurnConfirmOpen(false);
      onRefreshWallet();
      void loadAccountMeta();
    } catch (e) {
      onNotify("bad", String(e));
    } finally {
      setSigningBusy(false);
    }
  };

  const copyText = (val: string, label: string) => {
    void navigator.clipboard?.writeText(val).then(() => onNotify("ok", `${label} copied`));
  };

  return (
    <div>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10, marginBottom: 14 }}>
        <div>
          <h1 style={{ margin: 0 }}>{activeAcct.label}</h1>
          <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 2 }}>
            {isWatchOnly
              ? "Watch-only account (signing disabled)"
              : requiresPassphrase
                ? "Password-protected account (prompts on sign)"
                : `Auto-unlocked via OS secure vault (${cap?.secure_store_backend ?? "dpapi"})`}
          </div>
        </div>
        <StatusBadge tone={isWatchOnly ? "warn" : requiresPassphrase ? "accent" : "ok"}>
          {isWatchOnly ? "Watch-only" : requiresPassphrase ? "Protected" : "Ready"}
        </StatusBadge>
      </div>

      {/* Prominent Available to Spend + Separated Buckets (DESK-05 / Section 4.8) */}
      <div className="upow-metric-grid" style={{ marginBottom: 16 }}>
        <MetricCard
          label="Available to Spend"
          value={balance ? `${formatAtomic(balance.mature_spendable_atomic, 8)}` : "—"}
          sub="UPOW"
          tone="ok"
        />
        <MetricCard
          label="Confirmed"
          value={balance ? `${formatAtomic(balance.total_confirmed_atomic, 8)}` : "—"}
          sub={`${balance?.utxo_count ?? 0} UTXOs`}
        />
        <MetricCard
          label="Pending"
          value={history ? formatAtomic(history.pending_atomic, 8) : "0"}
          sub="Awaiting confirmation"
          tone={history && history.pending_atomic !== "0" ? "warn" : undefined}
        />
        <MetricCard
          label="Immature"
          value={balance ? `${formatAtomic(balance.immature_coinbase_atomic, 8)}` : "—"}
          sub="100-block coinbase lock"
        />
      </div>

      <div className="upow-tab-strip" role="tablist" aria-label="Wallet sections" style={{ marginBottom: 16 }}>
        {(
          [
            ["history", "History"],
            ["send", "Send"],
            ["multi", "Multi-send"],
            ["burn", "Burn"],
            ["receive", "Receive"],
            ["contacts", "Address Book"],
          ] as Array<[WalletSubTab, string]>
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            role="tab"
            className="upow-tab"
            aria-selected={subTab === id}
            onClick={() => setSubTab(id)}
          >
            {label}
          </button>
        ))}
      </div>

      {subTab === "history" && (
        <div style={{ display: "grid", gap: 16 }}>
          {historyError && (
            <div
              role="alert"
              className="upow-card"
              style={{ borderColor: "var(--bad)", color: "var(--bad)", fontSize: 13 }}
            >
              Balance history unavailable: {historyError}
            </div>
          )}
          <BalanceLineChart
            points={(history?.points ?? []).map((p) => ({
              timestampUnix: p.timestamp_unix,
              height: p.height,
              balanceAtomic: p.balance_atomic,
              deltaAtomic: p.delta_atomic,
            }))}
            range={range}
            onRangeChange={setRange}
          />

          <div className="kv-grid">
            <div className="kv-box">
              <div className="kv-box-label">Net Change</div>
              <div className="kv-box-val tabular upow-selectable">
                {history ? `${formatAtomic(history.net_change_atomic, 8)} UPOW` : "0 UPOW"}
              </div>
            </div>
            <div className="kv-box">
              <div className="kv-box-label">Total In</div>
              <div className="kv-box-val tabular upow-selectable" style={{ color: "var(--ok)" }}>
                {history ? `${formatAtomic(history.total_in_atomic, 8)} UPOW` : "0 UPOW"}
              </div>
            </div>
            <div className="kv-box">
              <div className="kv-box-label">Total Out</div>
              <div className="kv-box-val tabular upow-selectable">
                {history ? `${formatAtomic(history.total_out_atomic, 8)} UPOW` : "0 UPOW"}
              </div>
            </div>
            <div className="kv-box">
              <div className="kv-box-label">Mining Rewards</div>
              <div className="kv-box-val tabular upow-selectable">
                {history ? `${formatAtomic(history.mining_rewards_atomic, 8)} UPOW` : "0 UPOW"}
              </div>
            </div>
            <div className="kv-box">
              <div className="kv-box-label">Fees Paid</div>
              <div className="kv-box-val tabular upow-selectable">
                {history ? `${formatAtomic(history.fees_paid_atomic, 8)} UPOW` : "0 UPOW"}
              </div>
            </div>
            <div className="kv-box">
              <div className="kv-box-label">Burned</div>
              <div className="kv-box-val tabular upow-selectable">
                {history ? `${formatAtomic(history.burned_atomic, 8)} UPOW` : "0 UPOW"}
              </div>
            </div>
          </div>

          <div className="upow-card">
            <div style={{ fontWeight: 600, fontSize: 14, marginBottom: 10 }}>Transactions</div>
            {(history?.events ?? []).length === 0 ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>
                No confirmed transactions recorded for this wallet in the selected timeframe.
              </div>
            ) : (
              <div className="upow-table-wrap">
                <table className="upow-table">
                  <thead>
                    <tr>
                      <th>Type</th>
                      <th>Height</th>
                      <th>Delta (UPOW)</th>
                      <th>Fee</th>
                      <th>Tx ID</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(history?.events ?? []).map((ev) => (
                      <tr key={ev.txid}>
                        <td>
                          {!ev.confirmed ? (
                            <StatusBadge tone="warn">
                              Pending{ev.is_internal_transfer ? " (Internal)" : ""}
                            </StatusBadge>
                          ) : (
                            <StatusBadge tone={ev.kind === "reward" ? "ok" : ev.kind === "burn" ? "warn" : "default"}>
                              {ev.is_internal_transfer ? "Internal" : ev.kind}
                            </StatusBadge>
                          )}
                        </td>
                        <td className="tabular">
                          {ev.confirmed && ev.block_height > 0
                            ? `#${ev.block_height.toLocaleString("en-US")}`
                            : "Mempool"}
                        </td>
                        <td
                          className="tabular"
                          style={{ color: ev.delta_atomic.startsWith("-") ? "var(--bad)" : "var(--ok)" }}
                        >
                          {ev.delta_atomic.startsWith("-") ? "" : "+"}
                          {formatAtomic(ev.delta_atomic, 8)}
                        </td>
                        <td className="tabular">{formatAtomic(ev.fee_atomic, 8)}</td>
                        <td className="mono">{ev.txid.slice(0, 12)}…{ev.txid.slice(-6)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {(subTab === "send" || subTab === "multi" || subTab === "burn") && (
        <div className="upow-card form-stack">
          {subTab === "send" && (
            <>
              {maxEstimate?.consolidation_helpful && (
                <div
                  style={{
                    padding: "10px 12px",
                    borderRadius: 7,
                    border: "1px solid var(--line-subtle)",
                    background: "var(--surface-2)",
                    fontSize: 12.5,
                    display: "grid",
                    gap: 8,
                  }}
                >
                  <div>
                    <strong>UTXO Limit (128 inputs per transaction):</strong> Your wallet has{" "}
                    <span className="tabular">{balance?.utxo_count ?? 0}</span> UTXOs (
                    <span className="tabular">{formatAtomic(String(maxEstimate.spendable_total_atomic), 8)} UPOW</span>{" "}
                    spendable). A single transaction can spend at most{" "}
                    <span className="tabular">{maxEstimate.selected_input_count}</span> inputs (
                    <span className="tabular">{formatAtomic(String(maxEstimate.max_amount_atomic), 8)} UPOW</span>{" "}
                    max). Merge them into 1 larger UTXO by sending to yourself, then you can spend the combined balance in a single transaction.
                  </div>
                  <div>
                    <button
                      type="button"
                      className="upow-btn sm"
                      disabled={isWatchOnly}
                      onClick={() => void handleConsolidateUtxos()}
                    >
                      Consolidate {maxEstimate.selected_input_count} UTXOs → 1
                    </button>
                  </div>
                </div>
              )}
              <div>
                <label className="upow-label" htmlFor="desk-send-to">Recipient Address (ut21...)</label>
                {contacts.length > 0 && (
                  <select
                    aria-label="Pick recipient from Address Book"
                    className="upow-select"
                    style={{ marginBottom: 6 }}
                    value=""
                    onChange={(e) => {
                      if (e.target.value) setSendTo(e.target.value);
                    }}
                  >
                    <option value="">Pick from Address Book…</option>
                    {contacts.map((c) => (
                      <option key={c.id} value={c.address}>
                        {c.label} — {c.address.slice(0, 14)}…{c.address.slice(-6)}
                      </option>
                    ))}
                  </select>
                )}
                <input
                  id="desk-send-to"
                  className="upow-input mono"
                  placeholder="ut21..."
                  value={sendTo}
                  onChange={(e) => setSendTo(e.target.value)}
                />
              </div>
              <div>
                <label className="upow-label" htmlFor="desk-send-amt">Amount (UPOW)</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    id="desk-send-amt"
                    className="upow-input tabular"
                    placeholder="0.00"
                    value={sendAmount}
                    onChange={(e) => setSendAmount(e.target.value)}
                  />
                  <button type="button" className="upow-btn" onClick={() => void handleComputeMax("send")}>
                    Max
                  </button>
                </div>
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                <button type="button" className="upow-btn primary" disabled={isWatchOnly} onClick={() => void handlePrepareSend()}>
                  Prepare &amp; Simulate
                </button>
              </div>
            </>
          )}

          {subTab === "multi" && (
            <>
              {multiRows.map((row, idx) => (
                <div
                  key={idx}
                  style={{
                    display: "grid",
                    gridTemplateColumns: multiRows.length > 1 ? "1fr 140px auto" : "1fr 140px",
                    gap: 8,
                    alignItems: "center",
                  }}
                >
                  <input
                    className="upow-input mono"
                    placeholder={`Recipient ${idx + 1} (ut21...)`}
                    value={row.addr}
                    onChange={(e) => {
                      const next = [...multiRows];
                      next[idx] = { ...next[idx], addr: e.target.value };
                      setMultiRows(next);
                    }}
                  />
                  <input
                    className="upow-input tabular"
                    placeholder="Amount"
                    value={row.amt}
                    onChange={(e) => {
                      const next = [...multiRows];
                      next[idx] = { ...next[idx], amt: e.target.value };
                      setMultiRows(next);
                    }}
                  />
                  {multiRows.length > 1 && (
                    <button
                      type="button"
                      className="upow-btn sm danger"
                      aria-label={`Remove recipient ${idx + 1}`}
                      onClick={() => setMultiRows((rows) => rows.filter((_, i) => i !== idx))}
                    >
                      Remove
                    </button>
                  )}
                </div>
              ))}
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                <button
                  type="button"
                  className="upow-btn"
                  onClick={() => setMultiRows((r) => [...r, { addr: "", amt: "" }])}
                >
                  Add Recipient
                </button>
                {contacts.length > 0 && (
                  <select
                    aria-label="Add recipient from Address Book"
                    className="upow-select"
                    style={{ width: "auto", minWidth: 210 }}
                    value=""
                    onChange={(e) => {
                      const addr = e.target.value;
                      if (!addr) return;
                      setMultiRows((rows) => {
                        const emptyIdx = rows.findIndex((r) => !r.addr.trim());
                        if (emptyIdx >= 0) {
                          const next = [...rows];
                          next[emptyIdx] = { ...next[emptyIdx], addr };
                          return next;
                        }
                        return [...rows, { addr, amt: "" }];
                      });
                    }}
                  >
                    <option value="">Add from Address Book…</option>
                    {contacts.map((c) => (
                      <option key={c.id} value={c.address}>
                        {c.label} — {c.address.slice(0, 12)}…{c.address.slice(-6)}
                      </option>
                    ))}
                  </select>
                )}
                <button type="button" className="upow-btn primary" disabled={isWatchOnly} onClick={() => void handlePrepareMulti()}>
                  Prepare &amp; Simulate
                </button>
              </div>
            </>
          )}

          {subTab === "burn" && (
            <>
              <div style={{ fontSize: 13, color: "var(--warn)" }}>
                Protocol burn permanently destroys UPOW with no recipient address. This cannot be reversed.
              </div>
              <div style={{ display: "flex", gap: 6 }}>
                <input
                  className="upow-input tabular"
                  placeholder="Burn amount (UPOW)"
                  value={burnAmount}
                  onChange={(e) => setBurnAmount(e.target.value)}
                />
                <button type="button" className="upow-btn" onClick={() => void handleComputeMax("burn")}>
                  Max
                </button>
              </div>
              <div>
                <button type="button" className="upow-btn danger" disabled={isWatchOnly} onClick={() => void handlePrepareBurn()}>
                  Review Burn
                </button>
              </div>
            </>
          )}

          {/* Structured Human-Readable Preview — strictly scoped to active sub-tab */}
          {previewSummary && previewKind === subTab && (
            <div style={{ borderTop: "1px solid var(--line-subtle)", paddingTop: 14, display: "grid", gap: 10 }}>
              <div style={{ fontWeight: 600, fontSize: 13 }}>Transfer Summary</div>
              <div className="kv-grid">
                <div className="kv-box">
                  <div className="kv-box-label">Destination</div>
                  <div className="kv-box-val mono" style={{ fontSize: 12 }}>{String(previewSummary.recipient)}</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">Amount</div>
                  <div className="kv-box-val tabular">{formatAtomic(String(previewSummary.send_atomic), 8)} UPOW</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">Fee</div>
                  <div className="kv-box-val tabular">{formatAtomic(String(previewSummary.fee_atomic), 8)} UPOW</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">Change</div>
                  <div className="kv-box-val tabular">{formatAtomic(String(previewSummary.change_atomic), 8)} UPOW</div>
                </div>
                <div className="kv-box">
                  <div className="kv-box-label">Inputs</div>
                  <div className="kv-box-val tabular">{String(previewSummary.input_count ?? 0)}</div>
                </div>
              </div>
              {simReport && (
                <div style={{ display: "grid", gap: 4, fontSize: 12 }}>
                  <div style={{ color: simReport.eligible ? "var(--ok)" : "var(--bad)" }}>
                    Local simulation:{" "}
                    {simReport.eligible
                      ? `Valid & ready to sign (${simReport.inputs_count} inputs, ${simReport.estimated_frame_bytes} B, min fee ${String(simReport.min_fee_atomic)} uni)`
                      : simReport.blockers.join("; ") || "blocked"}
                  </div>
                  {simReport.warnings.length > 0 && (
                    <div style={{ color: "var(--warn)" }}>
                      {simReport.warnings.join(" ")}
                    </div>
                  )}
                </div>
              )}

              {/* DESK-12: Show passphrase input ONLY if native backend reports requires_passphrase === true */}
              {requiresPassphrase ? (
                <div>
                  <label className="upow-label" htmlFor="desk-sign-pass">
                    Wallet Password (required for this protected wallet)
                  </label>
                  <input
                    id="desk-sign-pass"
                    type="password"
                    className="upow-input"
                    placeholder="Enter wallet password"
                    value={sendPass}
                    onChange={(e) => setSendPass(e.target.value)}
                  />
                </div>
              ) : (
                <div style={{ fontSize: 12, color: "var(--muted)" }}>
                  Ready to sign using your auto-unlocked OS secure vault — no password prompt required.
                </div>
              )}

              {subTab !== "burn" && (
                <div style={{ display: "flex", gap: 8 }}>
                  <button
                    type="button"
                    className="upow-btn primary"
                    disabled={signingBusy || isWatchOnly || Boolean(simReport && !simReport.eligible)}
                    onClick={() => void handleSignSubmit()}
                  >
                    {signingBusy ? "Signing…" : "Sign & Broadcast"}
                  </button>
                  <button
                    type="button"
                    className="upow-btn ghost"
                    onClick={clearDraft}
                  >
                    Cancel
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {subTab === "receive" && (
        <div className="form-stack">
          <AddressCard address={activeAcct.address} label="Public UPOW-TESTNET-2 Receive Address" />
          <div>
            <button
              type="button"
              className="upow-btn primary"
              onClick={() => copyText(activeAcct.address, "Receive address")}
            >
              <Copy size={14} />
              Copy Address
            </button>
          </div>
        </div>
      )}

      {subTab === "contacts" && (
        <div className="upow-card form-stack">
          <div style={{ display: "grid", gridTemplateColumns: editingContactId ? "1fr 2fr auto auto" : "1fr 2fr auto", gap: 8 }}>
            <input className="upow-input" placeholder="Label" value={contactLabel} onChange={(e) => setContactLabel(e.target.value)} />
            <input className="upow-input mono" placeholder="ut21..." value={contactAddr} onChange={(e) => setContactAddr(e.target.value)} />
            <button
              type="button"
              className="upow-btn primary"
              onClick={() => {
                void callBackend("save_contact", {
                  id: editingContactId,
                  label: contactLabel.trim(),
                  address: contactAddr.trim(),
                  note: null,
                })
                  .then(() => {
                    const wasEdit = Boolean(editingContactId);
                    setEditingContactId(null);
                    setContactLabel("");
                    setContactAddr("");
                    onNotify("ok", wasEdit ? "Contact updated" : "Contact saved");
                    onRefreshWallet();
                  })
                  .catch((e) => onNotify("bad", String(e)));
              }}
            >
              {editingContactId ? "Update" : "Save"}
            </button>
            {editingContactId && (
              <button
                type="button"
                className="upow-btn ghost"
                onClick={() => {
                  setEditingContactId(null);
                  setContactLabel("");
                  setContactAddr("");
                }}
              >
                Cancel
              </button>
            )}
          </div>
          {contacts.length === 0 ? (
            <div style={{ color: "var(--muted)", fontSize: 13 }}>No saved contacts yet.</div>
          ) : (
            <div className="upow-table-wrap">
              <table className="upow-table">
                <thead>
                  <tr>
                    <th>Label</th>
                    <th>Address</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {contacts.map((c) => (
                    <tr key={c.id}>
                      <td>{c.label}</td>
                      <td className="mono">{c.address}</td>
                      <td>
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                          <button
                            type="button"
                            className="upow-btn sm primary"
                            onClick={() => {
                              setSendTo(c.address);
                              clearDraft();
                              setSubTab("send");
                            }}
                          >
                            Send
                          </button>
                          <button
                            type="button"
                            className="upow-btn sm"
                            onClick={() => {
                              setEditingContactId(c.id);
                              setContactLabel(c.label);
                              setContactAddr(c.address);
                            }}
                          >
                            Edit
                          </button>
                          <button
                            type="button"
                            className="upow-btn sm danger"
                            onClick={() => {
                              void callBackend("delete_contact", { id: c.id })
                                .then(() => {
                                  if (editingContactId === c.id) {
                                    setEditingContactId(null);
                                    setContactLabel("");
                                    setContactAddr("");
                                  }
                                  onNotify("info", "Contact deleted");
                                  onRefreshWallet();
                                })
                                .catch((e) => onNotify("bad", String(e)));
                            }}
                          >
                            Remove
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      )}

      <ConfirmDialog
        open={burnConfirmOpen}
        title="Confirm Permanent Protocol Burn"
        danger
        confirmLabel="Burn Permanently"
        body={
          <div>
            You are permanently destroying <strong>{burnAmount || "0"} UPOW</strong> on UPOW-TESTNET-2.
            This action cannot be reversed.
            {requiresPassphrase && (
              <input
                type="password"
                className="upow-input"
                style={{ marginTop: 12 }}
                placeholder="Enter wallet password"
                value={sendPass}
                onChange={(e) => setSendPass(e.target.value)}
              />
            )}
          </div>
        }
        onCancel={() => setBurnConfirmOpen(false)}
        onConfirm={() => void handleSignSubmit()}
      />
    </div>
  );
}
