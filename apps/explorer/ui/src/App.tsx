import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  APP_VERSION,
  ADDRESS_PREFIX,
  CHAIN_ID,
  ERA_BLOCKS,
  ERA_RATES_UPOW,
  GENESIS_ID,
  NETWORK_NAME,
  PRE_TAIL_GROSS_UPOW,
  RELEASE_TAG_URL,
  REPO_URL,
  TAIL_ANNUAL_UPOW,
  TAIL_START_HEIGHT,
  calcBlockUtilizationPct,
  formatAtomic,
  formatBytes,
  formatCountdown,
  normalizeHashrate,
  relativeDifficultyFromTargetHex,
  rewardInfo,
  t,
  type Locale,
} from "@upow/network-model";
import {
  BlockSizeChart,
  LanguageToggle,
  MetricCard,
  StatusBadge,
  ThemeToggle,
  UpowMark,
} from "@upow/ui";
import type { DashboardResponse, SearchBlockResult, StatusResponse } from "./types";

type Route = "/" | "/explorer" | "/addresses" | "/mempool" | "/status" | "/mine/" | "/whitepaper" | "/legal";

function resolveRoute(pathname: string): Route {
  if (pathname === "/mine" || pathname === "/mine/") return "/mine/";
  if (pathname.startsWith("/explorer")) return "/explorer";
  if (pathname.startsWith("/addresses")) return "/addresses";
  if (pathname.startsWith("/mempool")) return "/mempool";
  if (pathname.startsWith("/status")) return "/status";
  if (pathname.startsWith("/whitepaper")) return "/whitepaper";
  if (pathname.startsWith("/legal")) return "/legal";
  return "/";
}

function isValidUt21Fallback(addr: string): { ok: boolean; msg: string } {
  const s = addr.trim();
  if (s.startsWith("utn1")) return { ok: false, msg: "Retired UPOW-TESTNET-1 (utn1) address is incompatible." };
  if (s.length !== 89 || !s.startsWith(ADDRESS_PREFIX)) return { ok: false, msg: "Enter a valid 89-character ut21... address." };
  return { ok: true, msg: "Address format valid (canonical WASM check ready when loaded)." };
}

export function App() {
  const [route, setRoute] = useState<Route>(() => resolveRoute(window.location.pathname));
  const [locale, setLocale] = useState<Locale>(() => (localStorage.getItem("upow_locale") === "tr" ? "tr" : "en"));
  const [theme, setTheme] = useState<"dark" | "light">(() => (localStorage.getItem("upow_theme") === "light" ? "light" : "dark"));
  const [dash, setDash] = useState<DashboardResponse | null>(null);
  const [dashError, setDashError] = useState<string>("");
  const [statusData, setStatusData] = useState<StatusResponse | null>(null);

  // Explorer search & pagination state
  const [searchQ, setSearchQ] = useState(() => new URLSearchParams(window.location.search).get("q") || "");
  const [searchRes, setSearchRes] = useState<Record<string, unknown> | null>(null);
  const [searchErr, setSearchErr] = useState("");
  const [mempoolData, setMempoolData] = useState<{ available: boolean; rows: Array<Record<string, unknown>> } | null>(null);
  const [addrRows, setAddrRows] = useState<Array<Record<string, unknown>>>([]);

  // App-root persistent Web Miner state (lives across SPA route changes!)
  const workerRef = useRef<Worker | null>(null);
  const [minerActive, setMinerActive] = useState(false);
  const [minerState, setMinerState] = useState("idle");
  const [minerAddr, setMinerAddr] = useState("");
  const [minerDuty, setMinerDuty] = useState(50);
  const [minerConsent, setMinerConsent] = useState(false);
  const [pauseWhenHidden, setPauseWhenHidden] = useState(false);
  const [minerStats, setMinerStats] = useState({ height: 0, attempts: 0, hps: 0, wins: 0, stale: 0, expired: 0, rejected: 0, uncertain: 0, lastError: "", latencyMs: 0, provider: "" });
  const [addrAction, setAddrAction] = useState<"existing" | "import" | "create">("existing");
  const [addrCheckMsg, setAddrCheckMsg] = useState("");
  const [importFileText, setImportFileText] = useState("");
  const [importMsg, setImportMsg] = useState("");
  const [newKeyPass, setNewKeyPass] = useState("");
  const [newKeyRepeat, setNewKeyRepeat] = useState("");
  const [newKeyMsg, setNewKeyMsg] = useState("");
  const [createdAddr, setCreatedAddr] = useState("");
  const [createdJson, setCreatedJson] = useState("");
  const wasmValidatorRef = useRef<WebAssembly.Exports | null>(null);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    localStorage.setItem("upow_theme", theme);
  }, [theme]);

  useEffect(() => {
    localStorage.setItem("upow_locale", locale);
    document.documentElement.lang = locale;
  }, [locale]);

  useEffect(() => {
    if (minerActive) {
      document.title = `[MINING · ${minerState}] U-PoW`;
    } else {
      document.title = `U-PoW · ${t(locale, "heroTitle")} (${APP_VERSION} Testnet)`;
    }
  }, [minerActive, minerState, locale]);

  const navigate = useCallback((to: Route, qs = "") => {
    window.history.pushState({}, "", to + qs);
    setRoute(to);
  }, []);

  useEffect(() => {
    const onPop = () => {
      setRoute(resolveRoute(window.location.pathname));
      setSearchQ(new URLSearchParams(window.location.search).get("q") || "");
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const loadDashboard = useCallback(async () => {
    const view = new URLSearchParams(window.location.search).get("view") || "pilot";
    try {
      const r = await fetch(`/api/dashboard?view=${encodeURIComponent(view)}`, { cache: "no-store" });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const d = (await r.json()) as DashboardResponse;
      setDash(d);
      setDashError("");
    } catch (e) {
      setDashError(String(e));
    }
  }, []);

  const loadStatus = useCallback(async () => {
    try {
      const r = await fetch("/api/status", { cache: "no-store" });
      if (r.ok) setStatusData((await r.json()) as StatusResponse);
    } catch {
      // Keep last reading with stale state
    }
  }, []);

  useEffect(() => {
    void loadDashboard();
    void loadStatus();
    let es: EventSource | null = null;
    let pollTimer: number | null = null;
    try {
      es = new EventSource("/api/events");
      es.onmessage = () => { void loadDashboard(); };
      es.onerror = () => {
        if (pollTimer === null) {
          pollTimer = window.setInterval(() => { void loadDashboard(); void loadStatus(); }, 8000);
        }
      };
    } catch {
      pollTimer = window.setInterval(() => { void loadDashboard(); void loadStatus(); }, 8000);
    }
    const heartbeat = window.setInterval(() => { void loadStatus(); }, 15000);
    return () => {
      es?.close();
      if (pollTimer !== null) clearInterval(pollTimer);
      clearInterval(heartbeat);
    };
  }, [loadDashboard, loadStatus]);

  const stopMiner = useCallback(() => {
    const w = workerRef.current;
    if (w) {
      w.postMessage({ type: "stop" });
      w.terminate();
      workerRef.current = null;
    }
    setMinerActive(false);
    setMinerState("stopped");
  }, []);

  // Respect pagehide/freeze/visibilitychange lifecycle rules strictly
  useEffect(() => {
    const onPageHide = () => stopMiner();
    const onFreeze = () => workerRef.current?.postMessage({ type: "freeze" });
    const onVisibility = () => {
      if (document.hidden && pauseWhenHidden && workerRef.current) {
        stopMiner();
      }
    };
    window.addEventListener("pagehide", onPageHide);
    document.addEventListener("freeze", onFreeze);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      window.removeEventListener("pagehide", onPageHide);
      document.removeEventListener("freeze", onFreeze);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [pauseWhenHidden, stopMiner]);

  // Teardown only on actual App unmount
  useEffect(() => () => { stopMiner(); }, [stopMiner]);

  const validateAddressCanonical = useCallback(async (addr: string): Promise<{ ok: boolean; msg: string }> => {
    const s = addr.trim();
    if (s.startsWith("utn1")) return { ok: false, msg: "Retired UPOW-TESTNET-1 (utn1) address is incompatible." };
    try {
      if (!wasmValidatorRef.current) {
        const resp = await fetch("/mine/keys.wasm", { cache: "no-store" });
        if (resp.ok) {
          const imports = {
            browser: {
              fill_random: (ptr: number, len: number) => {
                const mem = new Uint8Array((wasmValidatorRef.current!.memory as WebAssembly.Memory).buffer);
                crypto.getRandomValues(mem.subarray(ptr, ptr + len));
                return 1;
              },
            },
          };
          const inst = await WebAssembly.instantiate(await resp.arrayBuffer(), imports);
          wasmValidatorRef.current = inst.instance.exports;
        }
      }
      const ex = wasmValidatorRef.current;
      if (ex && typeof ex.validate_address_ut21 === "function" && typeof ex.addr_ptr === "function") {
        const enc = new TextEncoder().encode(s);
        if (enc.length > 128) return { ok: false, msg: "Address too long." };
        const ptr = (ex.addr_ptr as () => number)();
        new Uint8Array((ex.memory as WebAssembly.Memory).buffer).set(enc, ptr);
        const code = (ex.validate_address_ut21 as (n: number) => number)(enc.length);
        if (code === 1) return { ok: true, msg: "Verified valid UPOW-TESTNET-2 (ut21) Bech32m address via Rust/WASM." };
        if (code === -2) return { ok: false, msg: "Retired UPOW-TESTNET-1 (utn1) address rejected." };
        if (code === -3) return { ok: false, msg: "Invalid Bech32m checksum or network." };
        return { ok: false, msg: "Invalid address format." };
      }
    } catch {
      // Fall back to strict format check if keys.wasm is unavailable
    }
    return isValidUt21Fallback(s);
  }, []);

  const startMiner = useCallback(async () => {
    if (minerActive) return;
    const check = await validateAddressCanonical(minerAddr);
    setAddrCheckMsg(check.msg);
    if (!check.ok) return;
    if (!minerConsent) return;

    const w = new Worker("/mine/worker.js");
    workerRef.current = w;
    setMinerActive(true);
    setMinerState("connecting");
    w.onmessage = ({ data }) => {
      if (workerRef.current !== w) return;
      if (data.type === "job") {
        setMinerState("mining");
        setMinerStats((s) => ({ ...s, height: data.height, latencyMs: data.latencyMs || 0, provider: data.provider || "", lastError: "" }));
      } else if (data.type === "progress") {
        setMinerState(data.state || "mining");
        setMinerStats((s) => ({
          ...s,
          attempts: data.attempts,
          hps: data.hps,
          wins: data.wins,
          stale: data.staleCount,
          expired: data.expiredCount,
          rejected: data.rejectedCount,
          uncertain: data.uncertainCount,
          height: data.height ?? s.height,
        }));
      } else if (data.type === "status") {
        setMinerState(data.state || "reconnecting");
        setMinerStats((s) => ({ ...s, lastError: data.lastError || "", latencyMs: data.latencyMs ?? s.latencyMs }));
      } else if (data.type === "candidate") {
        setMinerStats((s) => ({
          ...s,
          wins: data.wins ?? s.wins,
          stale: data.staleCount ?? s.stale,
          rejected: data.rejectedCount ?? s.rejected,
          uncertain: data.uncertainCount ?? s.uncertain,
          lastError: `Candidate ${data.outcome} @ height ${data.height}`,
        }));
      } else if (data.type === "fatal") {
        setMinerStats((s) => ({ ...s, lastError: `${data.error}${data.detail ? ` (${data.detail})` : ""}` }));
        stopMiner();
        setMinerState("safety_stop");
      } else if (data.type === "stopped") {
        setMinerActive(false);
        setMinerState("stopped");
      }
    };
    w.postMessage({ type: "start", address: minerAddr.trim(), duty: minerDuty });
  }, [minerActive, minerAddr, minerConsent, minerDuty, stopMiner, validateAddressCanonical]);

  const handleImportBackup = useCallback(async () => {
    setImportMsg("");
    try {
      const parsed = JSON.parse(importFileText) as Record<string, unknown>;
      if (parsed.network !== "ut2" && parsed.network !== NETWORK_NAME) {
        setImportMsg("Rejected: backup network is not UPOW-TESTNET-2 (ut2).");
        return;
      }
      const pubAddr = typeof parsed.address === "string" ? parsed.address.trim() : "";
      if (!pubAddr) {
        setImportMsg("Backup JSON contains no public address field.");
        return;
      }
      const v = await validateAddressCanonical(pubAddr);
      if (!v.ok) {
        setImportMsg(v.msg);
        return;
      }
      setMinerAddr(pubAddr);
      setImportMsg(`Loaded unverified public address field: ${pubAddr.slice(0, 16)}… Confirm before starting.`);
    } catch {
      setImportMsg("Invalid encrypted backup JSON file.");
    }
  }, [importFileText, validateAddressCanonical]);

  const handleGenerateKeypair = useCallback(async () => {
    setNewKeyMsg("");
    if (newKeyPass.length < 16) {
      setNewKeyMsg("Passphrase must be at least 16 characters.");
      return;
    }
    if (newKeyPass !== newKeyRepeat) {
      setNewKeyMsg("Passphrases do not match.");
      return;
    }
    try {
      await validateAddressCanonical("ut21"); // Ensure WASM module loaded
      const ex = wasmValidatorRef.current;
      if (!ex || typeof ex.generate !== "function") {
        setNewKeyMsg("Wallet WASM module unavailable on this host.");
        return;
      }
      const enc = new TextEncoder().encode(newKeyPass);
      const ptr = (ex.input_ptr as () => number)();
      new Uint8Array((ex.memory as WebAssembly.Memory).buffer).set(enc, ptr);
      const outLen = (ex.generate as (n: number) => number)(enc.length);
      if (!outLen) {
        setNewKeyMsg("Keypair generation failed.");
        return;
      }
      const outPtr = (ex.backup_ptr as () => number)();
      const jsonText = new TextDecoder().decode(new Uint8Array((ex.memory as WebAssembly.Memory).buffer).slice(outPtr, outPtr + outLen));
      const parsed = JSON.parse(jsonText) as { address?: string };
      setCreatedAddr(parsed.address || "");
      setCreatedJson(jsonText);
      setNewKeyPass("");
      setNewKeyRepeat("");
      setNewKeyMsg("Encrypted backup generated locally. Save the file before using this address.");
    } catch (e) {
      setNewKeyMsg(`Generation error: ${String(e)}`);
    }
  }, [newKeyPass, newKeyRepeat, validateAddressCanonical]);

  const runSearch = useCallback(async (q: string, offset = 0) => {
    const trimmed = q.trim();
    if (!trimmed) return;
    setSearchErr("");
    try {
      const r = await fetch(`/api/search?q=${encodeURIComponent(trimmed)}&offset=${offset}`, { cache: "no-store" });
      if (!r.ok) {
        setSearchRes(null);
        setSearchErr(`No result (HTTP ${r.status}).`);
        return;
      }
      setSearchRes((await r.json()) as Record<string, unknown>);
    } catch (e) {
      setSearchErr(String(e));
    }
  }, []);

  useEffect(() => {
    if (route === "/explorer" && searchQ) void runSearch(searchQ);
    if (route === "/mempool") {
      fetch("/api/mempool").then((r) => r.json()).then((d) => setMempoolData(d)).catch(() => {});
    }
    if (route === "/addresses") {
      fetch("/api/addresses").then((r) => r.json()).then((d) => setAddrRows(d.rows || [])).catch(() => {});
    }
  }, [route, runSearch, searchQ]);

  const hr = useMemo(() => normalizeHashrate(dash?.network_hashrate), [dash]);
  const tipHeightBig = useMemo(() => BigInt(dash?.active?.height ?? 0), [dash]);
  const rInfo = useMemo(() => rewardInfo(tipHeightBig, dash?.average_block_seconds), [tipHeightBig, dash?.average_block_seconds]);
  const relDiff = useMemo(() => dash?.relative_difficulty ?? (dash?.active?.target ? relativeDifficultyFromTargetHex(dash.active.target) : null), [dash]);

  const chartPoints = useMemo(() => {
    const blks = [...(dash?.blocks ?? [])].reverse();
    return blks.map((b) => ({ height: b.height, bytes: b.bytes }));
  }, [dash]);

  const hpsText = hr.displayState === "live" || hr.displayState === "estimating"
    ? (hr.estimatedHps !== null ? `${hr.estimatedHps.toFixed(2)} H/s` : "Estimating")
    : hr.displayState === "no_recent_blocks" ? "No recent blocks"
    : hr.displayState === "stale" ? "Stale"
    : "Unavailable";

  return (
    <div className="shell">
      <header className="topbar">
        <a href="/" className="brand-link" onClick={(e) => { e.preventDefault(); navigate("/"); }}>
          <UpowMark size={28} />
          <span>{t(locale, "brand")}</span>
          <StatusBadge tone="accent">{t(locale, "networkBadge")}</StatusBadge>
        </a>
        <nav className="nav-links" aria-label="Main navigation">
          <button type="button" className="nav-btn" aria-current={route === "/" ? "page" : undefined} onClick={() => navigate("/")}>{t(locale, "navHome")}</button>
          <button type="button" className="nav-btn" aria-current={route === "/explorer" ? "page" : undefined} onClick={() => navigate("/explorer")}>{t(locale, "navExplorer")}</button>
          <button type="button" className="nav-btn" aria-current={route === "/mine/" ? "page" : undefined} onClick={() => navigate("/mine/")}>{t(locale, "navMine")}</button>
          <button type="button" className="nav-btn" aria-current={route === "/status" ? "page" : undefined} onClick={() => navigate("/status")}>{t(locale, "navStatus")}</button>
          <a className="nav-btn" href="/guide">{t(locale, "navGuide")}</a>
          <button type="button" className="nav-btn" aria-current={route === "/whitepaper" ? "page" : undefined} onClick={() => navigate("/whitepaper")}>{t(locale, "navWhitepaper")}</button>
          <a className="nav-btn" href={RELEASE_TAG_URL} target="_blank" rel="noopener noreferrer">{t(locale, "navDownloads")}</a>
          <LanguageToggle locale={locale} onChange={setLocale} />
          <ThemeToggle theme={theme} onChange={setTheme} />
        </nav>
      </header>

      {minerActive && (
        <div className="miner-ribbon" role="status" aria-live="polite">
          <div>
            <strong>Web Miner: {minerState}</strong> · Height {minerStats.height} · {minerStats.hps.toFixed(2)} H/s · {minerStats.attempts} attempts · {minerStats.wins} accepted
          </div>
          <button type="button" className="upow-btn danger" onClick={stopMiner}>{t(locale, "stopMining")}</button>
        </div>
      )}

      {route === "/" && (
        <>
          <section className="hero">
            <div>
              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                <StatusBadge tone={dash?.live ? "ok" : "warn"}>
                  {dash?.live ? t(locale, "liveBadge") : t(locale, "offlineBadge")}
                </StatusBadge>
                <StatusBadge>{t(locale, "mainnetUnavailable")}</StatusBadge>
              </div>
              <h1>{t(locale, "heroTitle")}</h1>
              <p className="slogan">{t(locale, "heroSlogan")}</p>
              <p className="lead">{t(locale, "heroBody")} {t(locale, "noValueNotice")}</p>
              <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
                <a className="upow-btn primary" href={RELEASE_TAG_URL} target="_blank" rel="noopener noreferrer">{t(locale, "ctaDownload")}</a>
                <button type="button" className="upow-btn" onClick={() => navigate("/explorer")}>{t(locale, "ctaExplore")}</button>
                <button type="button" className="upow-btn" onClick={() => navigate("/mine/")}>{t(locale, "ctaMine")}</button>
              </div>
            </div>
            <div style={{ display: "flex", justifyContent: "center" }}>
              <UpowMark size={160} />
            </div>
          </section>

          <section className="upow-metric-grid" aria-label="Live testnet metrics">
            <MetricCard
              label={t(locale, "blockHeight")}
              value={dash ? String(dash.active.height) : "—"}
              sub={dashError ? "Unavailable" : `v${dash?.version ?? APP_VERSION} · ${dash?.live ? t(locale, "liveBadge") : t(locale, "offlineBadge")}`}
            />
            <MetricCard
              label={t(locale, "networkRate")}
              value={hpsText}
              sub={`${t(locale, "target120")} · ${hr.sampleCount} samples`}
            />
            <MetricCard
              label={t(locale, "relativeDifficulty")}
              value={relDiff ?? "Unavailable"}
              sub={dash?.average_block_seconds ? `Avg ${dash.average_block_seconds.toFixed(1)}s` : t(locale, "target120")}
            />
            <MetricCard
              label={t(locale, "nextReduction")}
              value={rInfo.tailActive ? "Tail active" : `${rInfo.remainingBlocks?.toLocaleString("en-US")} blocks`}
              sub={rInfo.tailActive ? t(locale, "tailActive") : formatCountdown(rInfo.remainingBlocks)}
            />
            <MetricCard
              label={t(locale, "totalMinted")}
              value={dash ? `${formatAtomic(dash.supply.minted_atomic, 2)} UPOW` : "—"}
              sub={`${t(locale, "totalBurned")}: ${dash ? formatAtomic(dash.supply.burned_atomic, 4) : "—"}`}
            />
            <MetricCard
              label={t(locale, "maxSupply")}
              value={t(locale, "uncapped")}
              sub={`${t(locale, "circulatingSupply")}: ${dash ? formatAtomic(dash.supply.circulating_atomic, 2) : "—"} UPOW`}
            />
          </section>

          <section className="section">
            <h2>Recent block sizes</h2>
            <BlockSizeChart points={chartPoints} onSelectHeight={(h) => { setSearchQ(String(h)); navigate("/explorer", `?q=${h}`); }} />
            <p style={{ fontSize: 13, color: "var(--muted)", marginTop: 12 }}>{t(locale, "feeCopy")}</p>
          </section>

          <section className="section upow-card">
            <h2 style={{ marginTop: 0 }}>Smooth 6-year annual emission (zero premine)</h2>
            <p style={{ color: "var(--muted)", fontSize: 14 }}>
              Pre-tail gross issuance through block 1,577,880 is <strong>{PRE_TAIL_GROSS_UPOW.toLocaleString("en-US")} UPOW</strong>.
              Permanent tail emission begins at height <strong>{TAIL_START_HEIGHT.toLocaleString("en-US")}</strong> ({TAIL_ANNUAL_UPOW.toLocaleString("en-US")} UPOW per target year).
            </p>
            <div className="upow-table-wrap">
              <table className="upow-table">
                <thead><tr><th>Era</th><th>Heights</th><th>Subsidy (UPOW)</th></tr></thead>
                <tbody>
                  {ERA_RATES_UPOW.map((rate, i) => (
                    <tr key={i}>
                      <td>{i < 6 ? `Year ${i + 1}` : "Year 7+ (Tail)"}</td>
                      <td className="tabular">{i < 6 ? `${(BigInt(i) * ERA_BLOCKS + 1n).toLocaleString("en-US")} – ${(BigInt(i + 1) * ERA_BLOCKS).toLocaleString("en-US")}` : `${TAIL_START_HEIGHT.toLocaleString("en-US")}+`}</td>
                      <td className="tabular">{rate.toLocaleString("en-US")}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </section>
        </>
      )}

      {route === "/explorer" && (
        <section className="section">
          <h1>{t(locale, "navExplorer")}</h1>
          <form className="search-bar" onSubmit={(e) => { e.preventDefault(); void runSearch(searchQ); }}>
            <input className="upow-input" value={searchQ} onChange={(e) => setSearchQ(e.target.value)} placeholder="Block height, block ID, TxID or ut21 address" aria-label="Search chain" />
            <button type="submit" className="upow-btn primary">Search</button>
            <button type="button" className="upow-btn" onClick={() => navigate("/addresses")}>Addresses</button>
            <button type="button" className="upow-btn" onClick={() => navigate("/mempool")}>Mempool</button>
          </form>
          {searchErr && <p style={{ color: "var(--bad)" }}>{searchErr}</p>}

          {searchRes && searchRes.type === "block" && (() => {
            const b = searchRes as unknown as SearchBlockResult;
            return (
              <div className="upow-card" style={{ marginBottom: 24 }}>
                <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}>
                  <h2 style={{ margin: 0 }}>{t(locale, "blockHeight")} {b.height}</h2>
                  <div style={{ display: "flex", gap: 6 }}>
                    <StatusBadge tone={b.canonical ? "ok" : "warn"}>{b.canonical ? "Canonical" : "Non-canonical"}</StatusBadge>
                    <StatusBadge>{b.totals_scope ?? "full_block"}</StatusBadge>
                  </div>
                </div>
                <div className="mono" style={{ fontSize: 12, color: "var(--muted)", marginTop: 8 }}>ID: {b.block_id}</div>
                <div className="upow-metric-grid" style={{ marginTop: 16 }}>
                  <MetricCard label="Size / Cap" value={formatBytes(b.bytes)} sub={b.utilization_pct ? `${b.utilization_pct}% of 8 MiB` : "Unavailable"} />
                  <MetricCard label="Subsidy" value={b.subsidy_atomic ? `${formatAtomic(b.subsidy_atomic)} UPOW` : "Unavailable"} />
                  <MetricCard label="Fees (recycled)" value={b.total_fees_atomic ? `${formatAtomic(b.total_fees_atomic)} UPOW` : "Unavailable"} />
                  <MetricCard label="Total burned" value={b.total_burned_atomic ? `${formatAtomic(b.total_burned_atomic)} UPOW` : "Unavailable"} sub={b.burn_op_count !== null && b.burn_op_count !== undefined ? `${b.burn_op_count} burn op(s)` : "Unknown"} />
                  <MetricCard label="Miner payout" value={b.total_miner_payout_atomic ? `${formatAtomic(b.total_miner_payout_atomic)} UPOW` : "Unavailable"} />
                  <MetricCard label="Net supply change" value={b.net_supply_change_atomic ? `${formatAtomic(b.net_supply_change_atomic)} UPOW` : "Unavailable"} />
                </div>
                <div className="upow-table-wrap" style={{ marginTop: 16 }}>
                  <table className="upow-table">
                    <thead><tr><th>TxID</th><th>Evidence badges</th><th>Fee (uni)</th><th>Burn (uni)</th><th>Bytes</th></tr></thead>
                    <tbody>
                      {b.transactions.map((tx) => (
                        <tr key={tx.txid}>
                          <td className="mono" style={{ fontSize: 12 }}>{tx.txid.slice(0, 20)}…</td>
                          <td>{(tx.badges ?? [tx.kind]).map((bg) => <StatusBadge key={bg} tone={bg.includes("Burn") ? "warn" : "default"}>{bg}</StatusBadge>)}</td>
                          <td className="tabular">{tx.fee_atomic}</td>
                          <td className="tabular">{tx.burn_atomic}</td>
                          <td className="tabular">{tx.frame_bytes}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
                {b.next_offset !== null && (
                  <button type="button" className="upow-btn" style={{ marginTop: 12 }} onClick={() => void runSearch(String(b.height), b.next_offset!)}>
                    Load next page (offset {b.next_offset})
                  </button>
                )}
              </div>
            );
          })()}

          {searchRes && searchRes.type !== "block" && (
            <pre className="upow-card mono" style={{ fontSize: 12, overflowX: "auto" }}>{JSON.stringify(searchRes, null, 2)}</pre>
          )}

          <h2>Recent blocks</h2>
          <div className="upow-card upow-table-wrap">
            <table className="upow-table">
              <thead><tr><th>{t(locale, "blockHeight")}</th><th>Block ID</th><th>Txs</th><th>Size</th><th>Utilization</th></tr></thead>
              <tbody>
                {(dash?.blocks ?? []).map((b) => (
                  <tr key={b.block_id}>
                    <td className="tabular"><button type="button" className="nav-btn" onClick={() => { setSearchQ(String(b.height)); void runSearch(String(b.height)); }}>{b.height}</button></td>
                    <td className="mono" style={{ fontSize: 12 }}>{b.block_id.slice(0, 24)}…</td>
                    <td className="tabular">{b.tx_count ?? "Body unavailable"}</td>
                    <td className="tabular">{formatBytes(b.bytes)}</td>
                    <td className="tabular">{calcBlockUtilizationPct(b.bytes) ? `${calcBlockUtilizationPct(b.bytes)}%` : "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {route === "/addresses" && (
        <section className="section">
          <h1>Addresses</h1>
          <div className="upow-card upow-table-wrap">
            <table className="upow-table">
              <thead><tr><th>Rank</th><th>Address</th><th>Total (UPOW)</th><th>Spendable</th><th>UTXOs</th></tr></thead>
              <tbody>
                {addrRows.map((row) => (
                  <tr key={String(row.address)}>
                    <td className="tabular">{String(row.rank)}</td>
                    <td className="mono" style={{ fontSize: 12 }}>{String(row.address)}</td>
                    <td className="tabular">{formatAtomic(String(row.total_atomic))}</td>
                    <td className="tabular">{formatAtomic(String(row.spendable_atomic))}</td>
                    <td className="tabular">{String(row.utxos)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      )}

      {route === "/mempool" && (
        <section className="section">
          <h1>Pending transfers (Mempool)</h1>
          {!mempoolData?.available ? <p style={{ color: "var(--muted)" }}>Mempool unavailable or disconnected from live node.</p> : (
            <div className="upow-card upow-table-wrap">
              {mempoolData.rows.length === 0 ? <p>Mempool is empty.</p> : (
                <table className="upow-table">
                  <thead><tr><th>TxID</th><th>Fee (uni)</th><th>Bytes</th></tr></thead>
                  <tbody>{mempoolData.rows.map((r) => <tr key={String(r.txid)}><td className="mono">{String(r.txid)}</td><td>{String(r.fee_atomic ?? "")}</td><td>{String(r.frame_bytes ?? "")}</td></tr>)}</tbody>
                </table>
              )}
            </div>
          )}
        </section>
      )}

      {route === "/status" && (
        <section className="section">
          <h1>{t(locale, "navStatus")}</h1>
          <div className="upow-metric-grid">
            <MetricCard label="Explorer" value={statusData?.components.explorer ?? "healthy"} />
            <MetricCard label="Node" value={statusData?.components.node ?? "unavailable"} sub={statusData?.sync_stage ?? ""} />
            <MetricCard label="Gateway" value={statusData?.components.gateway ?? "unavailable"} />
            <MetricCard label="Job provider" value={statusData?.components.job_provider ?? "unavailable"} />
            <MetricCard label="Hashrate state" value={hr.displayState} sub={hpsText} />
            <MetricCard label="Active nodes" value={statusData?.peer_count ?? "Unknown"} sub="Directly connected excluding self" />
          </div>
          <div className="upow-card" style={{ marginTop: 16 }}>
            <p style={{ margin: 0, fontSize: 14, color: "var(--muted)" }}>
              <strong>Sources:</strong> {statusData?.source_count ?? 1} · <strong>Independent comparison:</strong> {statusData?.independent_comparison ? "Yes" : "No (single operator source)"}
            </p>
            <p style={{ fontSize: 13, color: "var(--muted)", marginTop: 8 }}>{hr.scopeNote}</p>
            <p className="mono" style={{ fontSize: 12, color: "var(--muted)" }}>Chain ID: {CHAIN_ID}</p>
            <p className="mono" style={{ fontSize: 12, color: "var(--muted)" }}>Genesis ID: {GENESIS_ID}</p>
          </div>
        </section>
      )}

      {route === "/mine/" && (
        <section className="section" style={{ maxWidth: 820 }}>
          <h1>Web Miner · {t(locale, "networkBadge")}</h1>
          <p style={{ color: "var(--muted)" }}>{t(locale, "noValueNotice")} Single CPU worker using 128 MiB Argon2d RAM.</p>

          <div style={{ display: "flex", gap: 8, marginBottom: 16, flexWrap: "wrap" }}>
            <button type="button" className={addrAction === "existing" ? "upow-btn primary" : "upow-btn"} onClick={() => setAddrAction("existing")}>1. Use existing address</button>
            <button type="button" className={addrAction === "import" ? "upow-btn primary" : "upow-btn"} onClick={() => setAddrAction("import")}>2. Import encrypted backup</button>
            <button type="button" className={addrAction === "create" ? "upow-btn primary" : "upow-btn"} onClick={() => setAddrAction("create")}>3. Create new address</button>
          </div>

          {addrAction === "import" && (
            <div className="upow-card" style={{ marginBottom: 16 }}>
              <label className="upow-label" htmlFor="imp-json">Encrypted wallet backup JSON</label>
              <textarea id="imp-json" className="upow-textarea mono" rows={4} value={importFileText} onChange={(e) => setImportFileText(e.target.value)} placeholder='{"magic":"UPOW-KEYSTORE", ...}' />
              <button type="button" className="upow-btn" style={{ marginTop: 8 }} onClick={() => void handleImportBackup()}>Read & validate public address</button>
              {importMsg && <p style={{ fontSize: 13, color: "var(--accent-strong)" }}>{importMsg}</p>}
            </div>
          )}

          {addrAction === "create" && (
            <div className="upow-card" style={{ marginBottom: 16 }}>
              <label className="upow-label" htmlFor="kp-1">Passphrase (min 16 characters)</label>
              <input id="kp-1" className="upow-input" type="password" value={newKeyPass} onChange={(e) => setNewKeyPass(e.target.value)} />
              <label className="upow-label" htmlFor="kp-2" style={{ marginTop: 8 }}>Confirm passphrase</label>
              <input id="kp-2" className="upow-input" type="password" value={newKeyRepeat} onChange={(e) => setNewKeyRepeat(e.target.value)} />
              <button type="button" className="upow-btn primary" style={{ marginTop: 10 }} onClick={() => void handleGenerateKeypair()}>Generate ML-DSA-44 keypair</button>
              {newKeyMsg && <p style={{ fontSize: 13, color: "var(--accent-strong)" }}>{newKeyMsg}</p>}
              {createdAddr && (
                <div style={{ marginTop: 12 }}>
                  <div className="mono" style={{ fontSize: 12 }}>{createdAddr}</div>
                  <div style={{ display: "flex", gap: 8, marginTop: 8, flexWrap: "wrap" }}>
                    <a
                      className="upow-btn"
                      download={`upow-wallet-${createdAddr.slice(0, 10)}.wallet.json`}
                      href={URL.createObjectURL(new Blob([createdJson], { type: "application/json" }))}
                    >
                      Save encrypted backup
                    </a>
                    <button type="button" className="upow-btn primary" onClick={() => { setMinerAddr(createdAddr); setAddrAction("existing"); }}>Use this address</button>
                  </div>
                </div>
              )}
            </div>
          )}

          <div className="upow-card">
            <label className="upow-label" htmlFor="payout">Public payout address (ut21...)</label>
            <input id="payout" className="upow-input mono" value={minerAddr} onChange={(e) => setMinerAddr(e.target.value)} onBlur={() => { if (minerAddr.trim()) void validateAddressCanonical(minerAddr).then((v) => setAddrCheckMsg(v.msg)); }} placeholder="ut21… (never enter a private key)" />
            {addrCheckMsg && <p style={{ fontSize: 12, color: "var(--muted)", marginTop: 4 }}>{addrCheckMsg}</p>}

            <label className="upow-label" htmlFor="duty" style={{ marginTop: 12 }}>CPU duty</label>
            <select id="duty" className="upow-select" value={minerDuty} onChange={(e) => setMinerDuty(Number(e.target.value))}>
              <option value={25}>Light · 25%</option>
              <option value={50}>Balanced · 50%</option>
              <option value={75}>High · 75%</option>
            </select>

            <label style={{ display: "flex", gap: 8, alignItems: "flex-start", marginTop: 12, fontSize: 13 }}>
              <input type="checkbox" checked={pauseWhenHidden} onChange={(e) => setPauseWhenHidden(e.target.checked)} />
              <span>{t(locale, "hiddenPauseLabel")}</span>
            </label>
            <label style={{ display: "flex", gap: 8, alignItems: "flex-start", marginTop: 10, fontSize: 13, color: "var(--muted)" }}>
              <input type="checkbox" checked={minerConsent} onChange={(e) => setMinerConsent(e.target.checked)} />
              <span>{t(locale, "miningConsent")}</span>
            </label>

            <div style={{ display: "flex", gap: 8, marginTop: 16 }}>
              <button type="button" className="upow-btn primary" disabled={minerActive || !minerConsent || !minerAddr.trim()} onClick={() => void startMiner()}>{t(locale, "startMining")}</button>
              <button type="button" className="upow-btn danger" disabled={!minerActive} onClick={stopMiner}>{t(locale, "stopMining")}</button>
            </div>

            <div className="upow-metric-grid" style={{ marginTop: 16 }}>
              <MetricCard label="State" value={minerState} sub={minerStats.provider || "—"} />
              <MetricCard label="Job height" value={minerStats.height || "—"} sub={`${minerStats.latencyMs} ms lease`} />
              <MetricCard label="Local H/s" value={minerStats.hps.toFixed(2)} sub={`${minerStats.attempts} attempts`} />
              <MetricCard label="Accepted" value={minerStats.wins} sub={`Stale ${minerStats.stale} · Exp ${minerStats.expired} · Unk ${minerStats.uncertain}`} />
            </div>
            {minerStats.lastError && <p style={{ fontSize: 13, color: "var(--warn)", marginTop: 12 }}>{minerStats.lastError}</p>}
          </div>
        </section>
      )}

      {route === "/whitepaper" && (
        <section className="section upow-card" style={{ maxWidth: 820 }}>
          <h1>U-PoW Technical Whitepaper (1.0.3)</h1>
          <p style={{ color: "var(--muted)" }}>Monochrome academic edition documenting UPOW-TESTNET-2, DAA-03-6H, smooth-6y-annual issuance (775,791,000 UPOW pre-tail gross, 100 UPOW permanent tail, zero premine), Argon2d PoW, ML-DSA-44 signatures, explicit burns, and honest verification boundaries.</p>
          <a className="upow-btn primary" href="/whitepaper.pdf" target="_blank" rel="noopener noreferrer">Open Monochrome PDF</a>
        </section>
      )}

      {route === "/legal" && (
        <section className="section upow-card" style={{ maxWidth: 820 }}>
          <h1>Terms, Privacy & Disclaimers</h1>
          <p>{t(locale, "noValueNotice")} {t(locale, "mainnetUnavailable")}.</p>
          <p style={{ color: "var(--muted)" }}>Public testnet gateways are single-operator trusted providers. Signed transactions and blocks remain independently validated by full nodes.</p>
        </section>
      )}

      <footer className="footer">
        <div>U-PoW {APP_VERSION} · {t(locale, "networkBadge")} · Dual-licensed Apache-2.0 OR MIT</div>
        <div style={{ display: "flex", gap: 14, flexWrap: "wrap" }}>
          <a href={REPO_URL} target="_blank" rel="noopener noreferrer">Source</a>
          <a href="/guide">{t(locale, "navGuide")}</a>
          <a href="/whitepaper.pdf" target="_blank" rel="noopener noreferrer">{t(locale, "navWhitepaper")}</a>
          <a href="/status" onClick={(e) => { e.preventDefault(); navigate("/status"); }}>{t(locale, "navStatus")}</a>
          <a href="/legal" onClick={(e) => { e.preventDefault(); navigate("/legal"); }}>Privacy</a>
        </div>
      </footer>
    </div>
  );
}
