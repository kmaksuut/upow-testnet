import React, { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { APP_VERSION, NETWORK_NAME, REPO_URL, t } from "@upow/network-model";
import { StatusBadge, ToastHost, UpowMark, type ToastItem, type ToastTone } from "@upow/ui";
import type { DashboardResponse, StatusResponse } from "./types";
import { isValidUt21Fallback, parseRoute, routeTitle } from "./routes";

import HomePage from "./pages/HomePage";
const ExplorerPage = lazy(() => import("./pages/ExplorerPage"));
const PoolsPage = lazy(() => import("./pages/PoolsPage"));
const MinePage = lazy(() => import("./pages/MinePage"));
const DocsPage = lazy(() => import("./pages/DocsPage"));
const LegalPage = lazy(() => import("./pages/LegalPage"));

function RouteSkeleton() {
  return (
    <section className="route-skeleton" role="status" aria-label="Loading view">
      <div className="skeleton-bar" style={{ width: "36%", height: 28 }} />
      <div className="skeleton-bar" style={{ width: "70%", height: 14 }} />
      <div className="upow-card" style={{ minHeight: 112 }} />
      <div className="upow-card" style={{ minHeight: 360 }} />
    </section>
  );
}

export function App() {
  const [loc, setLoc] = useState(() => ({
    pathname: window.location.pathname,
    search: window.location.search,
  }));
  const parsed = useMemo(() => parseRoute(loc.pathname, loc.search), [loc.pathname, loc.search]);

  const [dash, setDash] = useState<DashboardResponse | null>(null);
  const [dashError, setDashError] = useState("");
  const [lastDashOkAt, setLastDashOkAt] = useState<number | null>(null);
  const [statusData, setStatusData] = useState<StatusResponse | null>(null);
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const [menuOpen, setMenuOpen] = useState(false);

  // Persistent Web Miner state across SPA routes — NEVER auto-starts; pauseWhenHidden defaults to true (D04)
  const workerRef = useRef<Worker | null>(null);
  const dashSeqRef = useRef(0);
  const [minerActive, setMinerActive] = useState(false);
  const [minerState, setMinerState] = useState("idle");
  const [minerAddr, setMinerAddr] = useState("");
  const [minerDuty, setMinerDuty] = useState(50);
  const [minerConsent, setMinerConsent] = useState(false);
  const [pauseWhenHidden, setPauseWhenHidden] = useState(true);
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

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", "dark");
    document.documentElement.lang = "en";
  }, []);

  useEffect(() => {
    document.title = minerActive
      ? `[MINING · ${minerState}] U-PoW`
      : routeTitle(parsed, APP_VERSION);
  }, [minerActive, minerState, parsed]);

  const navigate = useCallback((to: string) => {
    window.history.pushState({}, "", to);
    const url = new URL(to, window.location.origin);
    setLoc({ pathname: url.pathname, search: url.search });
    setMenuOpen(false);
    // Move keyboard focus to main heading after route transition
    window.requestAnimationFrame(() => {
      const h1 = document.querySelector<HTMLElement>("main h1");
      h1?.focus({ preventScroll: false });
    });
  }, []);

  useEffect(() => {
    const onPop = () => {
      setLoc({ pathname: window.location.pathname, search: window.location.search });
      setMenuOpen(false);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const loadDashboard = useCallback(async () => {
    const seq = ++dashSeqRef.current;
    const view = new URLSearchParams(window.location.search).get("view") || "pilot";
    try {
      const r = await fetch(`/api/dashboard?view=${encodeURIComponent(view)}`, {
        cache: "no-store",
        signal: AbortSignal.timeout(10_000),
      });
      if (!r.ok) throw new Error(`HTTP ${r.status}`);
      const snapshot = (await r.json()) as DashboardResponse;
      if (!snapshot?.active || !snapshot.supply || !Array.isArray(snapshot.blocks)) {
        throw new Error("Incomplete dashboard snapshot");
      }
      if (seq !== dashSeqRef.current) return;
      setDash(snapshot);
      setDashError("");
      setLastDashOkAt(Math.floor(Date.now() / 1000));
    } catch (e) {
      if (seq !== dashSeqRef.current) return;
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

  // Route-scoped live updates (O08 / WEB09):
  // - Static docs (/guide, /whitepaper, /legal): ZERO fetches, ZERO SSE.
  // - Home / Mine: single lightweight snapshot fetch, ZERO SSE.
  // - Explorer: ONE SSE stream; fallback polling cleared cleanly when SSE opens.
  useEffect(() => {
    if (parsed.section === "pools" || parsed.section === "guide" || parsed.section === "whitepaper" || parsed.section === "legal" || parsed.section === "notfound") {
      return;
    }

    void loadDashboard();
    if (parsed.section !== "explorer") {
      return;
    }

    void loadStatus();
    let es: EventSource | null = null;
    let pollTimer: number | null = null;
    let debounceTimer: number | null = null;

    const clearFallbackPoll = () => {
      if (pollTimer !== null) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
    };

    const scheduleFallbackPoll = () => {
      if (pollTimer !== null) return;
      const ms = document.hidden ? 30_000 : 12_000;
      pollTimer = window.setInterval(() => {
        void loadDashboard();
        void loadStatus();
      }, ms);
    };

    try {
      es = new EventSource("/api/events");
      es.onopen = () => {
        clearFallbackPoll();
      };
      const onChain = () => {
        clearFallbackPoll();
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

    const onVis = () => {
      if (pollTimer !== null) {
        clearFallbackPoll();
        scheduleFallbackPoll();
      }
    };
    document.addEventListener("visibilitychange", onVis);

    return () => {
      es?.close();
      clearFallbackPoll();
      if (debounceTimer !== null) clearTimeout(debounceTimer);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, [parsed.section, loadDashboard, loadStatus]);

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
    const onVis = () => {
      if (document.hidden && pauseWhenHidden && workerRef.current) stopMiner();
    };
    window.addEventListener("pagehide", onPageHide);
    document.addEventListener("visibilitychange", onVis);
    return () => {
      window.removeEventListener("pagehide", onPageHide);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, [pauseWhenHidden, stopMiner]);

  useEffect(() => () => stopMiner(), [stopMiner]);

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
            setMinerStats({
              height: Number(msg.height ?? 0),
              attempts: Number(msg.attempts ?? 0),
              hps: Number(msg.hps ?? 0),
              wins: Number(msg.wins ?? 0),
              stale: Number(msg.staleCount ?? 0),
              lastError: "",
            });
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
          case "candidate":
            setMinerStats((prev) => ({
              ...prev,
              wins: Number(msg.wins ?? prev.wins),
              stale: Number(msg.staleCount ?? prev.stale),
            }));
            if (String(msg.outcome ?? "") === "committed") {
              pushToast("ok", `Block candidate accepted at height #${msg.height}!`);
            }
            break;
          case "fatal":
            setMinerActive(false);
            setMinerState("error");
            setMinerStats((prev) => ({ ...prev, lastError: String(msg.error ?? "Worker error") }));
            worker.terminate();
            workerRef.current = null;
            break;
          case "stopped":
            setMinerActive(false);
            setMinerState("stopped");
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

  const navItems = [
    { id: "home", to: "/", label: t("navHome") },
    { id: "explorer", to: "/explorer", label: t("navExplorer") },
    { id: "pools", to: "/pools", label: "Pools" },
    { id: "mine", to: "/mine/", label: t("navMine") },
    { id: "guide", to: "/guide", label: t("navGuide") },
    { id: "whitepaper", to: "/whitepaper", label: t("navWhitepaper") },
  ] as const;

  return (
    <div className="shell">
      <a className="skip-link" href="#main-content">Skip to main content</a>
      <header className="topbar">
        <div className="topbar-left">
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
                aria-current={parsed.section === n.id ? "page" : undefined}
                onClick={(e) => {
                  e.preventDefault();
                  navigate(n.to);
                }}
              >
                {n.label}
              </a>
            ))}
          </nav>
        </div>

        <div className="topbar-right">
          <StatusBadge tone="accent">{NETWORK_NAME}</StatusBadge>
          <button
            type="button"
            className="upow-btn sm menu-toggle"
            aria-expanded={menuOpen}
            aria-controls="mobile-nav-drawer"
            aria-label={menuOpen ? "Close navigation menu" : "Open navigation menu"}
            onClick={() => setMenuOpen((o) => !o)}
          >
            {menuOpen ? "Close" : "Menu"}
          </button>
        </div>
      </header>

      <nav
        id="mobile-nav-drawer"
        className={`mobile-drawer${menuOpen ? " open" : ""}`}
        aria-label="Mobile navigation"
        hidden={!menuOpen}
      >
        {navItems.map((n) => (
          <a
            key={n.to}
            href={n.to}
            className="nav-btn"
            aria-current={parsed.section === n.id ? "page" : undefined}
            onClick={(e) => {
              e.preventDefault();
              navigate(n.to);
            }}
          >
            {n.label}
          </a>
        ))}
      </nav>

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
        <Suspense fallback={<RouteSkeleton />}>
          {parsed.section === "home" && (
            <HomePage dash={dash} dashError={dashError} onNavigate={navigate} />
          )}
          {parsed.section === "explorer" && (
            <ExplorerPage
              tab={parsed.explorerTab}
              entityKind={parsed.entityKind}
              entityId={parsed.entityId}
              dash={dash}
              dashError={dashError}
              statusData={statusData}
              lastDashOkAt={lastDashOkAt}
              onNavigate={navigate}
              onToast={pushToast}
            />
          )}
          {parsed.section === "mine" && (
            <MinePage
              dash={dash}
              minerActive={minerActive}
              minerState={minerState}
              minerAddr={minerAddr}
              setMinerAddr={setMinerAddr}
              minerDuty={minerDuty}
              setMinerDuty={setMinerDuty}
              minerConsent={minerConsent}
              setMinerConsent={setMinerConsent}
              pauseWhenHidden={pauseWhenHidden}
              setPauseWhenHidden={setPauseWhenHidden}
              minerStats={minerStats}
              addrCheckMsg={addrCheckMsg}
              setAddrCheckMsg={setAddrCheckMsg}
              onStart={startBrowserMining}
              onStop={stopMiner}
              onNavigate={navigate}
            />
          )}
          {parsed.section === "pools" && <PoolsPage key={parsed.canonicalPath} slug={parsed.entityId} />}
        {parsed.section === "guide" && <DocsPage kind="guide" />}
          {parsed.section === "whitepaper" && <DocsPage kind="whitepaper" />}
          {parsed.section === "legal" && <LegalPage />}
          {parsed.section === "notfound" && (
            <section className="section">
              <div className="upow-card">
                <h1 tabIndex={-1} style={{ marginTop: 0 }}>Page not found</h1>
                <p style={{ color: "var(--muted)", fontSize: 14 }}>
                  The requested route does not exist on U-PoW.
                </p>
                <a
                  href="/"
                  className="upow-btn primary"
                  onClick={(e) => {
                    e.preventDefault();
                    navigate("/");
                  }}
                >
                  Return Home
                </a>
              </div>
            </section>
          )}
        </Suspense>
      </main>

      <footer className="footer">
        <span>
          U-PoW v{APP_VERSION} · {NETWORK_NAME} · {t("noValueNotice")}
        </span>
        <div style={{ display: "flex", gap: 14, flexWrap: "wrap" }}>
          <a href="/explorer/supply" onClick={(e) => { e.preventDefault(); navigate("/explorer/supply"); }}>Supply</a>
          <a href="/explorer/status" onClick={(e) => { e.preventDefault(); navigate("/explorer/status"); }}>Status</a>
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
