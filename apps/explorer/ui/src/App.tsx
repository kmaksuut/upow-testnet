import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  APP_VERSION,
  ADDRESS_PREFIX,
  CHAIN_ID,
  GENESIS_ID,
  NETWORK_NAME,
  RELEASE_TAG_URL,
  REPO_URL,
  TARGET_BLOCK_SECONDS,
  computeShortWindowHashrate,
  formatAtomic,
  formatBytes,
  formatHashrateAuto,
  normalizeHashrate,
  relativeDifficultyFromTargetHex,
  t,
} from "@upow/network-model";
import {
  BlockSizeChart,
  Copy,
  Download,
  ExternalLink,
  HalvingScheduleChart,
  MetricCard,
  MiningCalculator,
  SafeMarkdown,
  Search,
  StatusBadge,
  ToastHost,
  UpowMark,
  extractToc,
  type ToastItem,
  type ToastTone,
} from "@upow/ui";
import type {
  AddressesRankingResponse,
  DashboardResponse,
  DocPayload,
  StatusResponse,
} from "./types";

type Route =
  | "/"
  | "/explorer"
  | "/addresses"
  | "/mempool"
  | "/status"
  | "/mine/"
  | "/guide"
  | "/whitepaper"
  | "/legal";

function resolveRoute(pathname: string): Route {
  if (pathname === "/mine" || pathname === "/mine/") return "/mine/";
  if (pathname.startsWith("/explorer")) return "/explorer";
  if (pathname.startsWith("/addresses")) return "/addresses";
  if (pathname.startsWith("/mempool")) return "/mempool";
  if (pathname.startsWith("/status")) return "/status";
  if (pathname.startsWith("/guide")) return "/guide";
  if (pathname.startsWith("/whitepaper")) return "/whitepaper";
  if (pathname.startsWith("/legal")) return "/legal";
  return "/";
}

function shortId(id: string | undefined | null, head = 10, tail = 8): string {
  if (!id) return "—";
  if (id.length <= head + tail + 3) return id;
  return `${id.slice(0, head)}…${id.slice(-tail)}`;
}

function isValidUt21Fallback(addr: string): { ok: boolean; msg: string } {
  const s = addr.trim();
  if (s.startsWith("utn1")) return { ok: false, msg: "Retired UPOW-TESTNET-1 (utn1) address is incompatible." };
  if (s.length !== 89 || !s.startsWith(ADDRESS_PREFIX)) {
    return { ok: false, msg: "Enter a valid 89-character ut21... address." };
  }
  return { ok: true, msg: "Address format valid (canonical Bech32m check verified by gateway)." };
}

function downloadJson(filename: string, data: unknown) {
  const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

function formatBlockAge(secs: number | null): string {
  if (secs === null || !Number.isFinite(secs) || secs < 0) return "—";
  const total = Math.floor(secs);
  if (total < 60) return `${total}s ago`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}m ${s}s ago`;
}

export function App() {
  const [route, setRoute] = useState<Route>(() => resolveRoute(window.location.pathname));
  const [dash, setDash] = useState<DashboardResponse | null>(null);
  const [dashError, setDashError] = useState<string>("");
  const [statusData, setStatusData] = useState<StatusResponse | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  // Explorer state
  const [searchQ, setSearchQ] = useState(() => new URLSearchParams(window.location.search).get("q") || "");
  const [searchFilter, setSearchFilter] = useState<"all" | "block" | "tx" | "address">("all");
  const [searchRes, setSearchRes] = useState<Record<string, unknown> | null>(null);
  const [searchErr, setSearchErr] = useState("");
  const [mempoolData, setMempoolData] = useState<{ available: boolean; rows: Array<Record<string, unknown>>; tx_count?: number } | null>(null);
  const [mempoolFilter, setMempoolFilter] = useState("");

  // 3-tab Addresses ranking state (WEB-02)
  const [addrTab, setAddrTab] = useState<"balances" | "blocks" | "transfers">("balances");
  const [addrWindow, setAddrWindow] = useState<"24h" | "7d" | "30d" | "all">("all");
  const [addrSort, setAddrSort] = useState<string>("balance");
  const [addrDir, setAddrDir] = useState<"asc" | "desc">("desc");
  const [addrFilter, setAddrFilter] = useState("");
  const [addrOffset, setAddrOffset] = useState(0);
  const [addrPage, setAddrPage] = useState<AddressesRankingResponse | null>(null);
  const [addrErr, setAddrErr] = useState("");

  // Docs state (/guide & /whitepaper)
  const [guideDoc, setGuideDoc] = useState<DocPayload | null>(null);
  const [guideFilter, setGuideFilter] = useState("");
  const [guideErr, setGuideErr] = useState("");
  const [wpDoc, setWpDoc] = useState<DocPayload | null>(null);
  const [wpErr, setWpErr] = useState("");

  // Persistent Web Miner state across SPA routes
  const workerRef = useRef<Worker | null>(null);
  const [minerActive, setMinerActive] = useState(false);
  const [minerState, setMinerState] = useState("idle");
  const [minerAddr, setMinerAddr] = useState("");
  const [minerDuty, setMinerDuty] = useState(50);
  const [minerConsent, setMinerConsent] = useState(false);
  const [pauseWhenHidden, setPauseWhenHidden] = useState(false);
  const [minerStats, setMinerStats] = useState({
    height: 0,
    attempts: 0,
    hps: 0,
    wins: 0,
    stale: 0,
    lastError: "",
  });
  const [addrCheckMsg, setAddrCheckMsg] = useState("");

  const pushToast = useCallback((tone: ToastTone, message: string) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
    setToasts((prev) => {
      if (prev.some((x) => x.tone === tone && x.message === message)) return prev;
      return [...prev.slice(-3), { id, tone, message, createdAt: Date.now(), durationMs: 2500 }];
    });
  }, []);

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((x) => x.id !== id));
  }, []);

  const copyWithToast = useCallback(
    (text: string, label = "Copied") => {
      void navigator.clipboard?.writeText(text).then(() => pushToast("ok", `${label} to clipboard`));
    },
    [pushToast]
  );

  // Force dark-only English-only regardless of obsolete stored localStorage theme/locale keys (WEB-06)
  useEffect(() => {
    document.documentElement.setAttribute("data-theme", "dark");
    document.documentElement.lang = "en";
  }, []);

  useEffect(() => {
    const titles: Record<Route, string> = {
      "/": "U-PoW — Universal Proof of Work | Argon2d PoW & Post-Quantum Blockchain",
      "/explorer": "Block Explorer — U-PoW (UPOW-TESTNET-2)",
      "/addresses": "Address Rankings — Balances, Blocks Mined & Transfers | U-PoW",
      "/mempool": "Live Mempool — Pending Transactions | U-PoW",
      "/mine/": "WebAssembly Solo Miner — Mine U-PoW in Your Browser",
      "/guide": `Integration & Operator Guide — U-PoW v${APP_VERSION}`,
      "/whitepaper": "Technical Whitepaper — U-PoW Post-Quantum Proof-of-Work Ledger",
      "/status": "Network Status & Telemetry — U-PoW (UPOW-TESTNET-2)",
      "/legal": "Terms & Privacy — U-PoW Public Testnet",
    };
    document.title = minerActive
      ? `[MINING · ${minerState}] U-PoW`
      : titles[route] ?? `U-PoW · Universal Proof of Work (v${APP_VERSION})`;
  }, [minerActive, minerState, route]);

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
      setDash((await r.json()) as DashboardResponse);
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
      // Preserve last status sample cleanly
    }
  }, []);

  // Single bounded live transport (LIVE-01): ONE SSE stream deferred slightly after paint
  useEffect(() => {
    void loadDashboard();
    let es: EventSource | null = null;
    let pollTimer: number | null = null;
    let debounceTimer: number | null = null;

    const scheduleFallbackPoll = () => {
      if (pollTimer !== null) clearInterval(pollTimer);
      const ms = document.hidden ? 30_000 : 10_000;
      pollTimer = window.setInterval(() => {
        void loadDashboard();
        void loadStatus();
      }, ms);
    };

    const startTimer = window.setTimeout(() => {
      void loadStatus();
      try {
        es = new EventSource("/api/events");
        const onChain = () => {
          if (debounceTimer !== null) clearTimeout(debounceTimer);
          debounceTimer = window.setTimeout(() => {
            void loadDashboard();
            void loadStatus();
          }, 300);
        };
        es.addEventListener("chain", onChain);
        es.onerror = () => {
          scheduleFallbackPoll();
        };
      } catch {
        scheduleFallbackPoll();
      }
    }, 150);

    const onVis = () => {
      if (pollTimer !== null) scheduleFallbackPoll();
    };
    document.addEventListener("visibilitychange", onVis);

    return () => {
      clearTimeout(startTimer);
      es?.close();
      if (pollTimer !== null) clearInterval(pollTimer);
      if (debounceTimer !== null) clearTimeout(debounceTimer);
      document.removeEventListener("visibilitychange", onVis);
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

  useEffect(() => {
    const onPageHide = () => stopMiner();
    const onBeforeUnload = () => stopMiner();
    const onUnload = () => stopMiner();
    const onFreeze = () => stopMiner();
    const onVis = () => {
      if (document.hidden && pauseWhenHidden && workerRef.current) stopMiner();
    };
    window.addEventListener("pagehide", onPageHide);
    window.addEventListener("beforeunload", onBeforeUnload);
    window.addEventListener("unload", onUnload);
    document.addEventListener("freeze", onFreeze);
    document.addEventListener("visibilitychange", onVis);
    return () => {
      window.removeEventListener("pagehide", onPageHide);
      window.removeEventListener("beforeunload", onBeforeUnload);
      window.removeEventListener("unload", onUnload);
      document.removeEventListener("freeze", onFreeze);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, [pauseWhenHidden, stopMiner]);

  useEffect(() => () => stopMiner(), [stopMiner]);

  const runSearch = useCallback(async (queryText: string) => {
    const clean = queryText.trim();
    if (!clean) return;
    setSearchErr("");
    setSearchRes(null);
    try {
      const r = await fetch(`/api/search?q=${encodeURIComponent(clean)}`, { cache: "no-store" });
      const data = (await r.json()) as Record<string, unknown>;
      if (!r.ok) {
        setSearchErr(String(data.error || `HTTP ${r.status}`));
        return;
      }
      setSearchRes(data);
    } catch (e) {
      setSearchErr(String(e));
    }
  }, []);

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
    if (route === "/addresses") void loadAddresses();
  }, [route, loadAddresses]);

  useEffect(() => {
    if (route === "/mempool") {
      fetch("/api/mempool", { cache: "no-store" })
        .then((r) => r.json())
        .then((d) => setMempoolData(d))
        .catch(() => setMempoolData({ available: false, rows: [] }));
    }
  }, [route]);

  useEffect(() => {
    if (route === "/explorer" && searchQ.trim()) {
      void runSearch(searchQ);
    }
  }, [route, searchQ, runSearch]);

  useEffect(() => {
    if (route === "/guide" && !guideDoc) {
      fetch("/api/docs/guide", { cache: "no-store" })
        .then(async (r) => {
          if (!r.ok) throw new Error(`HTTP ${r.status}`);
          return (await r.json()) as DocPayload;
        })
        .then(setGuideDoc)
        .catch((e) => setGuideErr(String(e)));
    }
    if (route === "/whitepaper" && !wpDoc) {
      fetch("/api/docs/whitepaper", { cache: "no-store" })
        .then(async (r) => {
          if (!r.ok) throw new Error(`HTTP ${r.status}`);
          return (await r.json()) as DocPayload;
        })
        .then(setWpDoc)
        .catch((e) => setWpErr(String(e)));
    }
  }, [route, guideDoc, wpDoc]);

  const startBrowserMining = () => {
    const check = isValidUt21Fallback(minerAddr);
    if (!check.ok) {
      setAddrCheckMsg(check.msg);
      return;
    }
    if (!minerConsent) {
      pushToast("warn", "Confirm device mining permission before starting.");
      return;
    }
    stopMiner();
    setMinerActive(true);
    setMinerState("initializing");
    setMinerStats({ height: 0, attempts: 0, hps: 0, wins: 0, stale: 0, lastError: "" });
    try {
      const worker = new Worker("/mine/worker.js");
      workerRef.current = worker;
      worker.onmessage = (ev) => {
        const msg = ev.data as Record<string, unknown>;
        if (!msg || workerRef.current !== worker) return;
        const msgType = String(msg.type ?? "");
        if (msgType === "ping") {
          try {
            worker.postMessage({ type: "pong", ts: msg.ts });
          } catch {
            stopMiner();
          }
          return;
        }
        switch (msgType) {
          case "job":
            setMinerState("mining");
            setMinerStats((prev) => ({
              ...prev,
              height: Number(msg.height ?? prev.height),
              lastError: "",
            }));
            break;
          case "progress":
            setMinerState(String(msg.state ?? "mining"));
            setMinerStats((prev) => ({
              height: Number(msg.height ?? prev.height),
              attempts: Number(msg.attempts ?? prev.attempts),
              hps: Number(msg.hps ?? prev.hps),
              wins: Number(msg.wins ?? prev.wins),
              stale: Number(msg.staleCount ?? prev.stale),
              lastError: "",
            }));
            break;
          case "status":
            setMinerState(String(msg.state ?? "reconnecting"));
            setMinerStats((prev) => ({
              ...prev,
              attempts: Number(msg.attempts ?? prev.attempts),
              wins: Number(msg.wins ?? prev.wins),
              stale: Number(msg.staleCount ?? prev.stale),
              lastError: msg.lastError ? String(msg.lastError) : "",
            }));
            break;
          case "candidate": {
            const outcome = String(msg.outcome ?? "");
            setMinerStats((prev) => ({
              ...prev,
              wins: Number(msg.wins ?? prev.wins),
              stale: Number(msg.staleCount ?? prev.stale),
            }));
            if (outcome === "committed") {
              pushToast("ok", `Block candidate accepted at height #${msg.height}!`);
            }
            break;
          }
          case "fatal":
            setMinerActive(false);
            setMinerState("error");
            setMinerStats((prev) => ({
              ...prev,
              lastError: String(msg.error ?? "Worker error"),
            }));
            worker.terminate();
            workerRef.current = null;
            break;
          case "stopped":
            setMinerActive(false);
            setMinerState("stopped");
            setMinerStats((prev) => ({
              ...prev,
              attempts: Number(msg.attempts ?? prev.attempts),
              wins: Number(msg.wins ?? prev.wins),
              stale: Number(msg.staleCount ?? prev.stale),
            }));
            worker.terminate();
            workerRef.current = null;
            break;
          default:
            if (msg.error) {
              setMinerStats((prev) => ({ ...prev, lastError: String(msg.error) }));
            }
            break;
        }
      };
      worker.onerror = (err) => {
        setMinerActive(false);
        setMinerState("error");
        setMinerStats((prev) => ({ ...prev, lastError: err.message || "Worker failed to start" }));
        worker.terminate();
        if (workerRef.current === worker) workerRef.current = null;
      };
      worker.postMessage({ type: "start", address: minerAddr.trim(), duty: minerDuty });
      pushToast("info", "Web Miner started in foreground tab.");
    } catch (e) {
      setMinerActive(false);
      setMinerState("error");
      setMinerStats((prev) => ({ ...prev, lastError: String(e) }));
    }
  };

  // Compute near-live 12-interval hashrate from API or fallback blocks (normalized snake_case)
  const shortHr = useMemo(() => {
    if (dash?.short_window_hashrate) return dash.short_window_hashrate;
    const samples = (dash?.blocks ?? [])
      .filter((b) => typeof b.work === "string" && /^[0-9a-f]+$/i.test(b.work))
      .map((b) => ({ height: b.height, timestamp: b.time, cumWork: BigInt("0x" + b.work) }));
    const res = computeShortWindowHashrate(samples, dash?.updated ?? Math.floor(Date.now() / 1000));
    return {
      display_state: res.displayState,
      estimated_hps: res.estimatedHps,
      interval_count: res.intervalCount,
      elapsed_seconds: res.elapsedSeconds,
      avg_block_seconds: res.avgBlockSeconds,
      tip_age_secs: res.tipAgeSecs,
      scope_note: res.scopeNote,
    };
  }, [dash]);

  const diagHr = useMemo(() => normalizeHashrate(dash?.network_hashrate), [dash]);
  const activeHeight = BigInt(dash?.active?.height ?? 0);
  const relDiff =
    dash?.relative_difficulty ??
    (dash?.active?.target ? relativeDifficultyFromTargetHex(dash.active.target) : null);

  const blockChartPoints = useMemo(
    () =>
      (dash?.blocks ?? []).map((b) => ({
        height: b.height,
        bytes: b.bytes,
        txCount: b.tx_count,
        timestamp: b.time,
      })),
    [dash]
  );

  const guideToc = useMemo(() => (guideDoc ? extractToc(guideDoc.markdown) : []), [guideDoc]);
  const wpToc = useMemo(() => (wpDoc ? extractToc(wpDoc.markdown) : []), [wpDoc]);

  const openExplorerTarget = (ref: string) => {
    setSearchQ(ref);
    navigate("/explorer", `?q=${encodeURIComponent(ref)}`);
  };

  const navItems: Array<{ to: Route; label: string }> = [
    { to: "/", label: t("navHome") },
    { to: "/explorer", label: t("navExplorer") },
    { to: "/addresses", label: t("navAddresses") },
    { to: "/mempool", label: t("navMempool") },
    { to: "/mine/", label: t("navMine") },
    { to: "/guide", label: t("navGuide") },
    { to: "/whitepaper", label: t("navWhitepaper") },
    { to: "/status", label: t("navStatus") },
  ];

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

  const filteredMempoolRows = useMemo(() => {
    const rows = mempoolData?.rows ?? [];
    const fq = mempoolFilter.trim().toLowerCase();
    if (!fq) return rows;
    return rows.filter((r) => String(r.txid ?? "").toLowerCase().includes(fq));
  }, [mempoolData, mempoolFilter]);

  return (
    <div className="shell">
      <a className="skip-link" href="#main-content">Skip to main content</a>
      <header className="topbar">
        <a
          className="brand-link"
          href="/"
          onClick={(e) => {
            e.preventDefault();
            navigate("/");
          }}
        >
          <UpowMark size={24} />
          <span>U-PoW</span>
        </a>
        <nav className="nav-links" aria-label="Primary navigation">
          {navItems.map((n) => (
            <a
              key={n.to}
              href={n.to}
              className="nav-btn"
              aria-current={route === n.to ? "page" : undefined}
              onClick={(e) => {
                e.preventDefault();
                navigate(n.to);
              }}
            >
              {n.label}
            </a>
          ))}
        </nav>
        <StatusBadge tone="accent">{NETWORK_NAME}</StatusBadge>
      </header>

      {minerActive && (
        <div className="miner-ribbon" role="status">
          <span className="tabular">
            Web Miner · <strong>{minerState}</strong> · {minerStats.hps.toFixed(2)} H/s · {minerStats.attempts.toLocaleString("en-US")} attempts
          </span>
          <div style={{ display: "flex", gap: 6 }}>
            <button type="button" className="upow-btn sm" onClick={() => navigate("/mine/")}>
              Open Miner
            </button>
            <button type="button" className="upow-btn sm danger" onClick={stopMiner}>
              Stop
            </button>
          </div>
        </div>
      )}

      <main id="main-content">
      {dashError && route === "/" && (
        <div className="upow-card section" style={{ borderColor: "var(--bad)", fontSize: 13 }}>
          Could not reach Explorer API ({dashError}). Showing last cached view if available.
        </div>
      )}

      {route === "/" && (
        <>
          <section className="hero">
            <div>
              <StatusBadge tone="accent">Testnet · v{APP_VERSION}</StatusBadge>
              <h1>{t("heroTitle")}</h1>
              <p className="slogan">{t("heroSlogan")}</p>
              <p className="lead">{t("heroBody")}</p>
              <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
                <a className="upow-btn primary" href={RELEASE_TAG_URL} target="_blank" rel="noopener noreferrer">
                  <Download size={15} />
                  {t("ctaDownload")}
                </a>
                <button type="button" className="upow-btn" onClick={() => navigate("/explorer")}>
                  <Search size={15} />
                  {t("ctaExplore")}
                </button>
                <button type="button" className="upow-btn" onClick={() => navigate("/mine/")}>
                  {t("ctaMine")}
                </button>
              </div>
            </div>
            <div className="upow-card" style={{ display: "grid", gap: 10 }}>
              <div style={{ fontSize: 12, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.05em" }}>
                Network Snapshot
              </div>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13 }}>
                <span style={{ color: "var(--muted)" }}>New Coins Created</span>
                <span className="tabular upow-selectable">
                  {dash ? `${formatAtomic(dash.minted_atomic, 0)} UPOW` : "—"}
                </span>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13 }}>
                <span style={{ color: "var(--muted)" }}>Total Burned</span>
                <span className="tabular upow-selectable">
                  {dash ? `${formatAtomic(dash.burned_atomic, 4)} UPOW` : "—"}
                </span>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13 }}>
                <span style={{ color: "var(--muted)" }}>Connected Peers</span>
                <span className="tabular">{dash?.peers ?? "—"}</span>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13 }}>
                <span style={{ color: "var(--muted)" }}>Mempool</span>
                <span className="tabular">{dash?.mempool ?? "—"} pending</span>
              </div>
            </div>
          </section>

          {/* Primary Metrics Row (HOME-03: pure Block Height — no version/Live badge inside height tile!) */}
          <section className="section">
            <div className="upow-metric-grid">
              <MetricCard
                label="Block Height"
                value={dash ? dash.active.height.toLocaleString("en-US") : "—"}
              />
              <MetricCard
                label="Estimated Network Hashrate"
                value={
                  shortHr.display_state === "stale"
                    ? "Quiet / Stale"
                    : shortHr.estimated_hps !== null
                      ? formatHashrateAuto(shortHr.estimated_hps)
                      : shortHr.display_state === "warming_up"
                        ? "Warming up"
                        : "Unavailable"
                }
                sub={
                  shortHr.display_state === "stale"
                    ? `No block for ${formatBlockAge(shortHr.tip_age_secs)}`
                    : shortHr.estimated_hps !== null
                      ? `12-block avg · Last block ${formatBlockAge(shortHr.tip_age_secs)}`
                      : `Last 12 intervals${diagHr.estimatedHps !== null ? ` · 2h diag: ${formatHashrateAuto(diagHr.estimatedHps)}` : ""}`
                }
              />
              <MetricCard
                label="Relative Difficulty"
                value={relDiff ?? "—"}
                sub={`Target ${TARGET_BLOCK_SECONDS}s`}
              />
              <MetricCard
                label="Time Between Blocks"
                value={
                  shortHr.avg_block_seconds !== null
                    ? `${shortHr.avg_block_seconds.toFixed(1)}s`
                    : dash?.average_block_seconds
                      ? `${dash.average_block_seconds.toFixed(1)}s`
                      : "—"
                }
                sub={`Target ${TARGET_BLOCK_SECONDS}s · ${shortHr.interval_count || dash?.sample_blocks || 0} blocks`}
              />
            </div>
          </section>

          {/* Interactive Mining Calculator (HOME-01) */}
          <section className="section">
            <MiningCalculator
              networkHashrateHps={shortHr.display_state === "stale" ? null : (shortHr.estimated_hps ?? diagHr.estimatedHps)}
              networkState={shortHr.display_state === "stale" ? "stale" : shortHr.estimated_hps !== null ? "live" : diagHr.displayState}
              currentHeight={activeHeight}
              localMinerHps={minerActive && minerStats.hps > 0 ? minerStats.hps : null}
            />
          </section>

          {/* Interactive Recent Block Sizes (HOME-02) & Halving Schedule (WEB-01) */}
          <section className="section two-col">
            <BlockSizeChart
              points={blockChartPoints}
              onSelectHeight={(h) => openExplorerTarget(String(h))}
            />
            <HalvingScheduleChart
              currentHeight={activeHeight}
              observedAvgBlockSecs={shortHr.avg_block_seconds ?? dash?.average_block_seconds}
            />
          </section>

          {/* Recent Blocks & Transfers Tables */}
          <section className="section two-col">
            <div className="upow-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                <h2 style={{ margin: 0, fontSize: 15 }}>Recent Blocks</h2>
                <button type="button" className="upow-btn sm ghost" onClick={() => navigate("/explorer")}>
                  View Explorer
                </button>
              </div>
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
                    {(dash?.blocks ?? []).slice(0, 8).map((b) => (
                      <tr key={b.block_id}>
                        <td className="tabular">
                          <button
                            type="button"
                            className="upow-btn sm ghost"
                            style={{ padding: "2px 4px", minHeight: 24, color: "var(--accent-strong)" }}
                            onClick={() => openExplorerTarget(String(b.height))}
                          >
                            #{b.height.toLocaleString("en-US")}
                          </button>
                        </td>
                        <td className="tabular">{b.tx_count ?? "—"}</td>
                        <td className="tabular">{formatBytes(b.bytes)}</td>
                        <td className="mono">{shortId(b.block_id, 8, 6)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>

            <div className="upow-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 10 }}>
                <h2 style={{ margin: 0, fontSize: 15 }}>Recent Transfers</h2>
                <button type="button" className="upow-btn sm ghost" onClick={() => navigate("/addresses")}>
                  Rankings
                </button>
              </div>
              {(dash?.transactions ?? []).length === 0 ? (
                <div style={{ color: "var(--muted)", fontSize: 13, padding: "16px 0" }}>
                  No user transfers recorded in recent blocks yet.
                </div>
              ) : (
                <div className="upow-table-wrap">
                  <table className="upow-table">
                    <thead>
                      <tr>
                        <th>Tx ID</th>
                        <th>Height</th>
                        <th>Amount</th>
                        <th>Fee</th>
                      </tr>
                    </thead>
                    <tbody>
                      {(dash?.transactions ?? []).slice(0, 8).map((tx) => (
                        <tr key={tx.txid}>
                          <td className="mono">
                            <button
                              type="button"
                              className="upow-btn sm ghost"
                              style={{ padding: "2px 4px", minHeight: 24, color: "var(--accent-strong)" }}
                              onClick={() => openExplorerTarget(tx.txid)}
                            >
                              {shortId(tx.txid, 8, 6)}
                            </button>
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
              )}
            </div>
          </section>
          {/* FAQ section matching FAQPage JSON-LD for Search & AI Discovery */}
          <section className="section" aria-labelledby="faq-heading">
            <h2 id="faq-heading" style={{ fontSize: 18, margin: "0 0 12px" }}>Frequently Asked Questions</h2>
            <div className="faq-grid">
              <details className="faq-item" open>
                <summary>What is U-PoW (Universal Proof of Work)?</summary>
                <p>U-PoW is an open-source, CPU-oriented Layer-1 blockchain network using memory-hard Argon2d proof of work (128 MiB scratchpad per worker) and post-quantum FIPS 204 ML-DSA-44 signatures, with zero premine and 120-second target block spacing.</p>
              </details>
              <details className="faq-item">
                <summary>How does Argon2d CPU mining work on U-PoW?</summary>
                <p>U-PoW mines directly on standard CPUs via desktop software, CLI solo miner, or the foreground WebAssembly browser miner at /mine/. Each mining job uses Argon2d with a 128 MiB scratchpad and SHA3-384 domain-separated commitments.</p>
              </details>
              <details className="faq-item">
                <summary>Why does U-PoW use ML-DSA-44 post-quantum signatures?</summary>
                <p>All standard transactions are authorized with NIST FIPS 204 ML-DSA-44 signatures bound to SHA3-384 digests and Bech32m v1 ut21 addresses, providing post-quantum signature security from genesis.</p>
              </details>
              <details className="faq-item">
                <summary>What is the U-PoW Halving Schedule?</summary>
                <p>Block rewards start at 1,000 UPOW and step down every 262,980 blocks through 700 (a 30% first reduction), 500, 350, 240, and 160 UPOW, converging to a permanent 100 UPOW block reward at block 1,577,881.</p>
              </details>
              <details className="faq-item">
                <summary>How do I query U-PoW data or integrate as an AI agent?</summary>
                <p>Fetch /llms.txt for a concise Markdown index, /llms-full.txt for complete documentation, /openapi.json for the OpenAPI 3.1.0 schema, /.well-known/agent-card.json for the A2A agent card, or request any page with Accept: text/markdown.</p>
              </details>
            </div>
          </section>
        </>
      )}

      {route === "/explorer" && (
        <section className="section">
          <h1 style={{ marginTop: 0, fontSize: 24 }}>Explorer</h1>
          <form
            className="search-bar"
            onSubmit={(e) => {
              e.preventDefault();
              window.history.replaceState({}, "", `/explorer?q=${encodeURIComponent(searchQ.trim())}`);
              void runSearch(searchQ);
            }}
          >
            <input
              className="upow-input mono"
              placeholder="Search block height, block ID, tx ID, or ut21... address"
              aria-label="Explorer search"
              value={searchQ}
              onChange={(e) => setSearchQ(e.target.value)}
            />
            <select
              className="upow-select"
              aria-label="Filter record type"
              style={{ width: 150, flex: "none" }}
              value={searchFilter}
              onChange={(e) => setSearchFilter(e.target.value as "all" | "block" | "tx" | "address")}
            >
              <option value="all">All records</option>
              <option value="block">Blocks</option>
              <option value="tx">Transactions</option>
              <option value="address">Addresses</option>
            </select>
            <button type="submit" className="upow-btn primary">
              <Search size={14} />
              Search
            </button>
            {(searchQ || searchFilter !== "all") && (
              <button
                type="button"
                className="upow-btn ghost"
                onClick={() => {
                  setSearchQ("");
                  setSearchFilter("all");
                  setSearchRes(null);
                  setSearchErr("");
                  window.history.replaceState({}, "", "/explorer");
                }}
              >
                Clear Filters
              </button>
            )}
          </form>

          {searchErr && (
            <div className="upow-card" style={{ borderColor: "var(--bad)", marginBottom: 14, fontSize: 13 }}>
              {searchErr}
            </div>
          )}

          {searchRes ? (
            <div className="upow-card">
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap", marginBottom: 14 }}>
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
                <button
                  type="button"
                  className="upow-btn sm"
                  onClick={() => downloadJson(`upow-${String(searchRes.type)}.json`, searchRes)}
                >
                  <Download size={14} />
                  Export JSON
                </button>
              </div>

              {searchRes.type === "block" && (
                <>
                  <div className="upow-metric-grid" style={{ marginBottom: 16 }}>
                    <MetricCard label="Height" value={Number(searchRes.height).toLocaleString("en-US")} />
                    <MetricCard label="Transactions" value={String(searchRes.tx_count ?? "—")} />
                    <MetricCard label="Size" value={formatBytes(Number(searchRes.bytes))} sub={searchRes.utilization_pct ? `${searchRes.utilization_pct}% of 8 MiB` : undefined} />
                    <MetricCard label="Fees" value={searchRes.total_fees_atomic ? `${formatAtomic(String(searchRes.total_fees_atomic), 8)}` : "Unavailable"} />
                  </div>
                  {searchRes.capacity && typeof searchRes.capacity === "object" && (() => {
                    const cap = searchRes.capacity as Record<string, unknown>;
                    return (
                      <div style={{ display: "grid", gap: 6, fontSize: 12, marginBottom: 14, padding: "10px 12px", borderRadius: 10, background: "rgba(255,255,255,0.03)", border: "1px solid var(--border)" }}>
                        <div style={{ fontWeight: 600, color: "var(--muted)" }}>
                          Block Capacity Breakdown · First limiting: <span style={{ color: "var(--fg)" }}>{String(cap.first_limiting_resource ?? "none")}</span>
                        </div>
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 14 }} className="tabular">
                          <span>Bytes: {Number(cap.bytes_used ?? 0).toLocaleString("en-US")} / {Number(cap.bytes_cap ?? 8388608).toLocaleString("en-US")}</span>
                          <span>Normal txs: {String(cap.normal_txs_used ?? 0)} / {String(cap.normal_txs_cap ?? 2048)}</span>
                          <span>Inputs: {String(cap.inputs_used ?? 0)} / {String(cap.inputs_cap ?? 4096)}</span>
                          <span>Outputs (incl. coinbase): {String(cap.outputs_used_incl_coinbase ?? 0)} / {String(cap.outputs_cap ?? 3000)}</span>
                          <span>Auth group cap: {String(cap.auth_groups_cap ?? 2048)}</span>
                        </div>
                      </div>
                    );
                  })()}
                  <div style={{ display: "grid", gap: 6, fontSize: 13, marginBottom: 16 }}>
                    <div>
                      <span style={{ color: "var(--muted)" }}>Block ID: </span>
                      <span className="mono">{String(searchRes.block_id)}</span>{" "}
                      <button type="button" className="upow-btn sm ghost" style={{ minHeight: 22, padding: "0 4px" }} onClick={() => copyWithToast(String(searchRes.block_id), "Block ID copied")}>
                        <Copy size={12} />
                      </button>
                    </div>
                    <div>
                      <span style={{ color: "var(--muted)" }}>Parent ID: </span>
                      <span className="mono">{String(searchRes.parent_id)}</span>
                    </div>
                    <div>
                      <span style={{ color: "var(--muted)" }}>Timestamp: </span>
                      <span className="tabular">{new Date(Number(searchRes.time) * 1000).toLocaleString()}</span>
                    </div>
                  </div>
                  <div className="upow-table-wrap">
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
                              <button
                                type="button"
                                className="upow-btn sm ghost"
                                style={{ minHeight: 24, padding: "2px 4px", color: "var(--accent-strong)" }}
                                onClick={() => openExplorerTarget(String(tx.txid))}
                              >
                                {shortId(String(tx.txid), 10, 8)}
                              </button>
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

              {searchRes.type === "transaction" && (
                <div style={{ display: "grid", gap: 14 }}>
                  <div className="upow-metric-grid">
                    <MetricCard label="Block Height" value={String(searchRes.height)} />
                    <MetricCard label="Confirmations" value={String(searchRes.confirmations)} />
                    <MetricCard label="Fee" value={formatAtomic(String(searchRes.fee_atomic ?? "0"), 8)} sub="UPOW" />
                    <MetricCard label="Burned" value={formatAtomic(String(searchRes.burn_atomic ?? "0"), 8)} sub="UPOW" />
                  </div>
                  <div style={{ fontSize: 13 }}>
                    <span style={{ color: "var(--muted)" }}>Transaction ID: </span>
                    <span className="mono">{String(searchRes.txid)}</span>{" "}
                    <button type="button" className="upow-btn sm ghost" style={{ minHeight: 22, padding: "0 4px" }} onClick={() => copyWithToast(String(searchRes.txid), "Transaction ID copied")}>
                      <Copy size={12} />
                    </button>
                  </div>
                  <div className="upow-table-wrap">
                    <table className="upow-table">
                      <thead>
                        <tr>
                          <th>Output Address</th>
                          <th>Role</th>
                          <th>Amount (UPOW)</th>
                        </tr>
                      </thead>
                      <tbody>
                        {((searchRes.outputs as Array<Record<string, unknown>>) ?? []).map((o, idx) => (
                          <tr key={idx}>
                            <td className="mono">
                              <button
                                type="button"
                                className="upow-btn sm ghost"
                                style={{ minHeight: 24, padding: "2px 4px", color: "var(--accent-strong)" }}
                                onClick={() => openExplorerTarget(String(o.address))}
                              >
                                {String(o.address)}
                              </button>
                            </td>
                            <td>{String(o.kind)}</td>
                            <td className="tabular">{formatAtomic(String(o.atomic ?? "0"), 8)}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              {searchRes.type === "address" && (
                <div style={{ display: "grid", gap: 14 }}>
                  <div style={{ fontSize: 13 }}>
                    <span style={{ color: "var(--muted)" }}>Address: </span>
                    <span className="mono">{String(searchRes.address)}</span>{" "}
                    <button type="button" className="upow-btn sm ghost" style={{ minHeight: 22, padding: "0 4px" }} onClick={() => copyWithToast(String(searchRes.address), "Address copied")}>
                      <Copy size={12} />
                    </button>
                  </div>
                  <div className="upow-metric-grid">
                    <MetricCard label="Total Balance" value={`${formatAtomic(String(searchRes.total_atomic ?? "0"), 8)}`} sub="UPOW" />
                    <MetricCard label="Available to Spend" value={`${formatAtomic(String(searchRes.spendable_atomic ?? "0"), 8)}`} sub="UPOW" />
                    <MetricCard label="Immature Rewards" value={`${formatAtomic(String(searchRes.immature_atomic ?? "0"), 8)}`} sub="UPOW" />
                    <MetricCard label="UTXOs" value={String(searchRes.utxos ?? 0)} />
                  </div>
                  <div className="upow-table-wrap">
                    <table className="upow-table">
                      <thead>
                        <tr>
                          <th>Transaction ID</th>
                          <th>Type</th>
                          <th>Height</th>
                          <th>Net Change</th>
                        </tr>
                      </thead>
                      <tbody>
                        {((searchRes.activity as Array<Record<string, unknown>>) ?? []).map((a) => (
                          <tr key={String(a.txid)}>
                            <td className="mono">
                              <button
                                type="button"
                                className="upow-btn sm ghost"
                                style={{ minHeight: 24, padding: "2px 4px", color: "var(--accent-strong)" }}
                                onClick={() => openExplorerTarget(String(a.txid))}
                              >
                                {shortId(String(a.txid), 10, 8)}
                              </button>
                            </td>
                            <td>{String(a.kind)}</td>
                            <td className="tabular">#{Number(a.height).toLocaleString("en-US")}</td>
                            <td className="tabular">{formatAtomic(String(a.net_atomic ?? "0"), 8)} UPOW</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}
            </div>
          ) : (
            <div className="upow-card">
              <div style={{ fontSize: 13, color: "var(--muted)", marginBottom: 10 }}>
                Recent blocks on {NETWORK_NAME}:
              </div>
              <div className="upow-table-wrap">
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
                          <button
                            type="button"
                            className="upow-btn sm ghost"
                            style={{ minHeight: 24, padding: "2px 4px", color: "var(--accent-strong)" }}
                            onClick={() => openExplorerTarget(String(b.height))}
                          >
                            #{b.height.toLocaleString("en-US")}
                          </button>
                        </td>
                        <td className="tabular">{b.tx_count ?? "—"}</td>
                        <td className="tabular">{formatBytes(b.bytes)}</td>
                        <td className="tabular">{new Date(b.time * 1000).toLocaleString()}</td>
                        <td className="mono">{shortId(b.block_id, 10, 8)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </section>
      )}

      {route === "/addresses" && (
        <section className="section">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10, marginBottom: 12 }}>
            <div>
              <h1 style={{ margin: 0, fontSize: 24 }}>Addresses</h1>
              <div style={{ fontSize: 12, color: "var(--muted)" }}>
                {addrPage
                  ? `Snapshot block #${addrPage.snapshot_height.toLocaleString("en-US")} · Coverage: ${addrPage.coverage} · ${addrPage.matched_addresses.toLocaleString("en-US")} matched`
                  : "Loading snapshot rankings…"}
              </div>
            </div>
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
            <input
              className="upow-input mono"
              placeholder="Filter by ut21... address prefix or substring"
              aria-label="Filter addresses"
              value={addrFilter}
              onChange={(e) => {
                setAddrOffset(0);
                setAddrFilter(e.target.value);
              }}
            />
            {addrTab !== "balances" && (
              <select
                className="upow-select"
                aria-label="Timeframe window"
                style={{ width: 130, flex: "none" }}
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
            )}
            {(addrFilter || addrWindow !== "all") && (
              <button
                type="button"
                className="upow-btn ghost"
                onClick={() => {
                  setAddrFilter("");
                  setAddrWindow("all");
                  setAddrOffset(0);
                }}
              >
                Clear Filters
              </button>
            )}
          </div>

          {addrErr && (
            <div className="upow-card" style={{ borderColor: "var(--bad)", marginBottom: 12, fontSize: 13 }}>
              {addrErr}
            </div>
          )}

          <div className="upow-card">
            <div className="upow-table-wrap">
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
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("balance")}>
                            Total (UPOW)
                          </button>
                        </th>
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("spendable")}>
                            Available
                          </button>
                        </th>
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("utxos")}>
                            UTXOs
                          </button>
                        </th>
                      </>
                    )}
                    {addrTab === "blocks" && (
                      <>
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("blocks")}>
                            Blocks Mined
                          </button>
                        </th>
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("rewards")}>
                            Rewards (UPOW)
                          </button>
                        </th>
                        <th>Last Block</th>
                      </>
                    )}
                    {addrTab === "transfers" && (
                      <>
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("tx_count")}>
                            Outgoing Txs
                          </button>
                        </th>
                        <th>
                          <button type="button" className="upow-btn sm ghost" style={{ padding: 0, minHeight: 20 }} onClick={() => handleSortToggle("transferred")}>
                            External Sent (UPOW)
                          </button>
                        </th>
                        <th>Last Block</th>
                      </>
                    )}
                  </tr>
                </thead>
                <tbody>
                  {(addrPage?.rows ?? []).length === 0 ? (
                    <tr>
                      <td colSpan={5} style={{ color: "var(--muted)", padding: "18px 8px" }}>
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
                          <span>No addresses match this tab and window yet.</span>
                          {addrFilter.trim().length === 89 && addrFilter.trim().toLowerCase().startsWith("ut21") && (
                            <button
                              type="button"
                              className="upow-btn sm primary"
                              onClick={() => {
                                const target = addrFilter.trim().toLowerCase();
                                setSearchQ(target);
                                navigate("/explorer");
                                void runSearch(target);
                              }}
                            >
                              Inspect Unused Address (0 UPOW)
                            </button>
                          )}
                        </div>
                      </td>
                    </tr>
                  ) : (
                    (addrPage?.rows ?? []).map((row) => (
                      <tr key={String(row.address)}>
                        <td className="tabular">{String(row.rank)}</td>
                        <td className="mono">
                          <button
                            type="button"
                            className="upow-btn sm ghost"
                            style={{ minHeight: 24, padding: "2px 4px", color: "var(--accent-strong)" }}
                            onClick={() => openExplorerTarget(String(row.address))}
                          >
                            {shortId(String(row.address), 12, 8)}
                          </button>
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
            {addrPage && (
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 12, fontSize: 12 }}>
                <span style={{ color: "var(--muted)" }}>
                  Showing {addrPage.rows.length ? addrPage.offset + 1 : 0}–{addrPage.offset + addrPage.rows.length} of {addrPage.matched_addresses}
                </span>
                <div style={{ display: "flex", gap: 6 }}>
                  <button
                    type="button"
                    className="upow-btn sm"
                    disabled={addrPage.previous_offset === null}
                    onClick={() => setAddrOffset(addrPage.previous_offset ?? 0)}
                  >
                    Previous
                  </button>
                  <button
                    type="button"
                    className="upow-btn sm"
                    disabled={addrPage.next_offset === null}
                    onClick={() => setAddrOffset(addrPage.next_offset ?? 0)}
                  >
                    Next
                  </button>
                </div>
              </div>
            )}
          </div>
        </section>
      )}

      {route === "/mempool" && (
        <section className="section">
          <h1 style={{ marginTop: 0, fontSize: 24 }}>Mempool</h1>
          <div className="search-bar">
            <input
              className="upow-input mono"
              placeholder="Filter pending transactions by tx ID"
              value={mempoolFilter}
              onChange={(e) => setMempoolFilter(e.target.value)}
            />
            {mempoolFilter && (
              <button type="button" className="upow-btn ghost" onClick={() => setMempoolFilter("")}>
                Clear Filter
              </button>
            )}
          </div>
          <div className="upow-card">
            {!mempoolData?.available ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>
                Live mempool snapshot is currently unavailable.
              </div>
            ) : filteredMempoolRows.length === 0 ? (
              <div style={{ color: "var(--muted)", fontSize: 13 }}>
                No pending transactions in the mempool right now.
              </div>
            ) : (
              <div className="upow-table-wrap">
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
                        <td className="mono">{String(row.txid)}</td>
                        <td className="tabular">
                          {row.seen_unix_ms ? new Date(Number(row.seen_unix_ms)).toLocaleString() : "—"}
                        </td>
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
        </section>
      )}

      {route === "/mine/" && (
        <section className="section mine-panel">
          <h1 style={{ marginTop: 0, fontSize: 24 }}>Web Miner</h1>
          <p style={{ color: "var(--muted)", fontSize: 14, marginTop: 0 }}>
            Mine solo in this browser tab using WebAssembly Argon2d (128 MiB per worker). Testnet units have no monetary value.
          </p>
          <div className="upow-card mine-grid">
            <div>
              <label className="upow-label" htmlFor="web-miner-addr">
                Public Testnet Payout Address (ut21...)
              </label>
              <input
                id="web-miner-addr"
                className="upow-input mono"
                autoComplete="off"
                autoCapitalize="off"
                spellCheck={false}
                maxLength={89}
                placeholder="ut21... (never enter a private key)"
                value={minerAddr}
                onChange={(e) => {
                  setMinerAddr(e.target.value);
                  setAddrCheckMsg(e.target.value.trim() ? isValidUt21Fallback(e.target.value).msg : "");
                }}
              />
              {addrCheckMsg && (
                <div style={{ fontSize: 12, color: "var(--muted)", marginTop: 4 }}>{addrCheckMsg}</div>
              )}
            </div>

            <div>
              <label className="upow-label" htmlFor="web-miner-duty">
                Work / Rest Duty Ratio ({minerDuty}%)
              </label>
              <select
                id="web-miner-duty"
                className="upow-select"
                value={minerDuty}
                onChange={(e) => setMinerDuty(Number(e.target.value))}
              >
                <option value={25}>Light · 25%</option>
                <option value={50}>Balanced · 50%</option>
                <option value={75}>High · 75%</option>
              </select>
            </div>

            <label style={{ display: "flex", gap: 8, alignItems: "flex-start", fontSize: 13, color: "var(--muted)" }}>
              <input
                type="checkbox"
                checked={minerConsent}
                onChange={(e) => setMinerConsent(e.target.checked)}
                style={{ marginTop: 3, accentColor: "var(--accent-strong)", flex: "none" }}
              />
              <span>{t("miningConsent")}</span>
            </label>

            <label style={{ display: "flex", gap: 8, alignItems: "center", fontSize: 13, color: "var(--muted)" }}>
              <input
                type="checkbox"
                checked={pauseWhenHidden}
                onChange={(e) => setPauseWhenHidden(e.target.checked)}
                style={{ accentColor: "var(--accent-strong)", flex: "none" }}
              />
              <span>{t("hiddenPauseLabel")}</span>
            </label>

            <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
              <button
                type="button"
                className="upow-btn primary"
                disabled={minerActive}
                onClick={startBrowserMining}
              >
                {t("startMining")}
              </button>
              <button type="button" className="upow-btn danger" disabled={!minerActive} onClick={stopMiner}>
                {t("stopMining")}
              </button>
            </div>

            <div className="upow-metric-grid">
              <MetricCard label="Status" value={minerState} tone={minerActive ? "ok" : undefined} />
              <MetricCard label="Hashrate" value={`${minerStats.hps.toFixed(2)} H/s`} />
              <MetricCard label="Attempts" value={minerStats.attempts.toLocaleString("en-US")} />
              <MetricCard label="Accepted" value={minerStats.wins.toLocaleString("en-US")} />
            </div>

            {minerStats.lastError && (
              <div style={{ fontSize: 12, color: "var(--bad)" }}>{minerStats.lastError}</div>
            )}
          </div>
        </section>
      )}

      {route === "/guide" && (
        <section className="section">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10, marginBottom: 16 }}>
            <div>
              <h1 style={{ margin: 0, fontSize: 24 }}>Integration Guide</h1>
              <div style={{ fontSize: 12, color: "var(--muted)" }}>
                Rendered from authoritative repository GUIDE.md · {NETWORK_NAME}
              </div>
            </div>
            <input
              type="search"
              className="upow-input"
              style={{ maxWidth: 280 }}
              placeholder="Filter guide sections…"
              aria-label="Filter guide sections"
              value={guideFilter}
              onChange={(e) => setGuideFilter(e.target.value)}
            />
          </div>
          {guideErr ? (
            <div className="upow-card" style={{ borderColor: "var(--bad)" }}>
              Could not load guide ({guideErr}).
            </div>
          ) : !guideDoc ? (
            <div className="upow-card" style={{ color: "var(--muted)" }}>Loading guide…</div>
          ) : (
            <div className="doc-layout">
              <aside className="doc-toc" aria-label="Guide table of contents">
                <div style={{ fontSize: 11, fontWeight: 600, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.05em", marginBottom: 8 }}>
                  Contents
                </div>
                {guideToc.map((h) => (
                  <a
                    key={h.id}
                    href={`#${h.id}`}
                    style={{ paddingLeft: (h.level - 1) * 10 + 6 }}
                  >
                    {h.text}
                  </a>
                ))}
              </aside>
              <div className="upow-card">
                <SafeMarkdown markdown={guideDoc.markdown} filterQuery={guideFilter} />
              </div>
            </div>
          )}
        </section>
      )}

      {route === "/whitepaper" && (
        <section className="section">
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 10, marginBottom: 16 }}>
            <div>
              <h1 style={{ margin: 0, fontSize: 24 }}>U-PoW Technical Whitepaper</h1>
              <div style={{ fontSize: 12, color: "var(--muted)" }}>
                Read Online · v{APP_VERSION} · {NETWORK_NAME}
              </div>
            </div>
            <div style={{ display: "flex", gap: 8 }}>
              <a className="upow-btn primary" href="/whitepaper.pdf" download="upow-whitepaper-1.0.3.pdf">
                <Download size={14} />
                Download PDF
              </a>
              <a className="upow-btn" href="/whitepaper.pdf" target="_blank" rel="noopener noreferrer">
                <ExternalLink size={14} />
                Open PDF
              </a>
            </div>
          </div>
          {wpErr ? (
            <div className="upow-card" style={{ borderColor: "var(--bad)" }}>
              Could not load whitepaper HTML source ({wpErr}). You can still use Download PDF above.
            </div>
          ) : !wpDoc ? (
            <div className="upow-card" style={{ color: "var(--muted)" }}>Loading whitepaper…</div>
          ) : (
            <div className="doc-layout">
              <aside className="doc-toc" aria-label="Whitepaper table of contents">
                <div style={{ fontSize: 11, fontWeight: 600, color: "var(--muted)", textTransform: "uppercase", letterSpacing: "0.05em", marginBottom: 8 }}>
                  Contents
                </div>
                {wpToc.map((h) => (
                  <a
                    key={h.id}
                    href={`#${h.id}`}
                    style={{ paddingLeft: (h.level - 1) * 10 + 6 }}
                  >
                    {h.text}
                  </a>
                ))}
              </aside>
              <div className="upow-card">
                <SafeMarkdown markdown={wpDoc.markdown} />
              </div>
            </div>
          )}
        </section>
      )}

      {route === "/status" && (
        <section className="section">
          <h1 style={{ marginTop: 0, fontSize: 24 }}>Network Status</h1>
          <div className="upow-metric-grid" style={{ marginBottom: 16 }}>
            <MetricCard label="Explorer" value={statusData?.components?.explorer ?? "healthy"} tone="ok" />
            <MetricCard
              label="Node"
              value={statusData?.components?.node ?? "—"}
              tone={statusData?.components?.node === "healthy" ? "ok" : "warn"}
            />
            <MetricCard label="Sync Stage" value={statusData?.sync_stage ?? "—"} />
            <MetricCard label="Peers" value={statusData?.peer_count ?? "—"} />
          </div>
          <div className="upow-card" style={{ fontSize: 13, display: "grid", gap: 8 }}>
            <div>
              <strong style={{ color: "var(--muted)" }}>Chain ID:</strong> <span className="mono">{CHAIN_ID}</span>
            </div>
            <div>
              <strong style={{ color: "var(--muted)" }}>Genesis ID:</strong> <span className="mono">{GENESIS_ID}</span>
            </div>
            <div>
              <strong style={{ color: "var(--muted)" }}>Scope note:</strong>{" "}
              <span style={{ color: "var(--muted)" }}>
                {statusData?.scope_note ?? "Single operator observation source; independent peer agreement is not established by one node."}
              </span>
            </div>
          </div>
        </section>
      )}

      {route === "/legal" && (
        <section className="section">
          <div className="upow-card">
            <h1 style={{ marginTop: 0, fontSize: 24 }}>Terms &amp; Privacy</h1>
            <p style={{ color: "var(--muted)", fontSize: 14 }}>
              UPOW-TESTNET-2 is a public experimental test network. Testnet units carry zero monetary value.
              Never send private keys or recovery codes to this website. Local key generation runs exclusively inside your browser.
            </p>
          </div>
        </section>
      )}

      </main>
      <footer className="footer">
        <span>
          U-PoW v{APP_VERSION} · {NETWORK_NAME} · {t("noValueNotice")}
        </span>
        <div style={{ display: "flex", gap: 14, flexWrap: "wrap" }}>
          <a href="/guide" onClick={(e) => { e.preventDefault(); navigate("/guide"); }}>Guide</a>
          <a href="/whitepaper" onClick={(e) => { e.preventDefault(); navigate("/whitepaper"); }}>Whitepaper</a>
          <a href="/llms.txt">llms.txt</a>
          <a href="/openapi.json">OpenAPI</a>
          <a href="/legal" onClick={(e) => { e.preventDefault(); navigate("/legal"); }}>Terms</a>
          <a href={REPO_URL} target="_blank" rel="noopener noreferrer">GitHub</a>
        </div>
      </footer>

      <ToastHost toasts={toasts} onDismiss={dismissToast} />
    </div>
  );
}
