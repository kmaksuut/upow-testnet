import React from "react";
import {
  APP_VERSION,
  NETWORK_NAME,
  RELEASE_TAG_URL,
  REPO_URL,
  formatAtomic,
  formatHashrateAuto,
} from "@upow/network-model";
import { StatusBadge } from "@upow/ui";
import type { DashboardResponse } from "../types";
import { formatBlockAge, formatTimestamp } from "../routes";

interface HomePageProps {
  dash: DashboardResponse | null;
  dashError: string;
  onNavigate: (path: string) => void;
}

/** Lightweight inline SVG depicting a new block entering the canonical chain. */
function BlockEnteringChainSvg() {
  return (
    <svg
      viewBox="0 0 380 180"
      width={380}
      height={180}
      role="img"
      aria-label="Illustration of a verified block entering the U-PoW chain"
    >
      <defs>
        <linearGradient id="upowAccentBlock" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0%" stopColor="#ffb38b" stopOpacity="0.95" />
          <stop offset="100%" stopColor="#e59a72" stopOpacity="0.85" />
        </linearGradient>
      </defs>
      {/* Connector links */}
      <line x1="88" y1="90" x2="122" y2="90" stroke="#39414f" strokeWidth="3" strokeLinecap="round" />
      <line x1="184" y1="90" x2="218" y2="90" stroke="#39414f" strokeWidth="3" strokeLinecap="round" />
      <line x1="280" y1="90" x2="312" y2="90" stroke="#ffb38b" strokeWidth="2.5" strokeDasharray="5 5" strokeLinecap="round" />

      {/* Existing canonical blocks */}
      <g>
        <rect x="26" y="58" width="62" height="64" rx="10" fill="#1b1f26" stroke="#2f3644" strokeWidth="1.5" />
        <text x="57" y="88" textAnchor="middle" fill="#a8afba" fontSize="11" fontFamily="ui-monospace,monospace">N-2</text>
        <rect x="40" y="99" width="34" height="5" rx="2.5" fill="#2f3644" />
      </g>
      <g>
        <rect x="122" y="58" width="62" height="64" rx="10" fill="#1b1f26" stroke="#2f3644" strokeWidth="1.5" />
        <text x="153" y="88" textAnchor="middle" fill="#a8afba" fontSize="11" fontFamily="ui-monospace,monospace">N-1</text>
        <rect x="136" y="99" width="34" height="5" rx="2.5" fill="#2f3644" />
      </g>
      <g>
        <rect x="218" y="58" width="62" height="64" rx="10" fill="#222730" stroke="#e59a72" strokeWidth="1.5" />
        <text x="249" y="88" textAnchor="middle" fill="#f2f1ed" fontSize="11" fontFamily="ui-monospace,monospace" fontWeight="600">N</text>
        <rect x="232" y="99" width="34" height="5" rx="2.5" fill="#e59a72" opacity="0.7" />
      </g>

      {/* Incoming block */}
      <g className="hero-block-new">
        <rect x="306" y="56" width="56" height="68" rx="10" fill="url(#upowAccentBlock)" />
        <text x="334" y="87" textAnchor="middle" fill="#27150d" fontSize="11" fontFamily="ui-monospace,monospace" fontWeight="700">N+1</text>
        <rect x="319" y="99" width="30" height="5" rx="2.5" fill="#27150d" opacity="0.45" />
      </g>

      <text x="190" y="152" textAnchor="middle" fill="#a8afba" fontSize="11" fontFamily="Inter,system-ui,sans-serif">
        Argon2d PoW (128 MiB) · ML-DSA-44 · 120s target
      </text>
    </svg>
  );
}

export default function HomePage({ dash, dashError, onNavigate }: HomePageProps) {
  const shortHr = dash?.short_window_hashrate;

  return (
    <>
      <section className="hero" aria-labelledby="home-hero-heading">
        <div>
          <StatusBadge tone="accent">Testnet · {NETWORK_NAME} · v{APP_VERSION}</StatusBadge>
          <h1 id="home-hero-heading" tabIndex={-1}>Universal Proof of Work</h1>
          <p className="slogan">One CPU. A place in the network.</p>
          <p className="lead">
            An open-source, CPU-oriented Layer-1 blockchain secured by memory-hard Argon2d proof of work
            and post-quantum ML-DSA-44 signatures. Zero premine, no login, and no token required.
            Testnet units carry zero monetary value; Mainnet is not launched.
          </p>
          <div style={{ display: "flex", flexWrap: "wrap", gap: 10 }}>
            <a
              className="upow-btn primary"
              href="/guide"
              onClick={(e) => {
                e.preventDefault();
                onNavigate("/guide");
              }}
            >
              Get started
            </a>
            <a
              className="upow-btn"
              href="/explorer"
              onClick={(e) => {
                e.preventDefault();
                onNavigate("/explorer");
              }}
            >
              Explore blocks
            </a>
          </div>
        </div>
        <div className="hero-visual">
          <BlockEnteringChainSvg />
        </div>
      </section>

      <section className="section" aria-labelledby="how-it-works-heading">
        <h2 id="how-it-works-heading" style={{ fontSize: 20, margin: "0 0 14px" }}>How U-PoW works</h2>
        <div className="home-grid">
          <article className="upow-card">
            <h3 style={{ margin: "0 0 8px", fontSize: 16 }}>CPU-oriented mining</h3>
            <p style={{ margin: 0, color: "var(--muted)", fontSize: 13.5, lineHeight: 1.55 }}>
              Every block proof uses Argon2d with a 128 MiB scratchpad per worker and 120-second target spacing
              via DAA-03-6H difficulty retargeting. Solo mine from Desktop, CLI, or the opt-in browser miner.
            </p>
          </article>
          <article className="upow-card">
            <h3 style={{ margin: "0 0 8px", fontSize: 16 }}>Post-quantum signatures</h3>
            <p style={{ margin: 0, color: "var(--muted)", fontSize: 13.5, lineHeight: 1.55 }}>
              Standard transactions are authorized with NIST FIPS 204 ML-DSA-44 signatures bound to SHA3-384
              digests and Bech32m v1 <code className="mono">ut21…</code> addresses from genesis.
            </p>
          </article>
          <article className="upow-card">
            <h3 style={{ margin: "0 0 8px", fontSize: 16 }}>Verifiable supply</h3>
            <p style={{ margin: 0, color: "var(--muted)", fontSize: 13.5, lineHeight: 1.55 }}>
              Zero premine. Block rewards follow the <code className="mono">smooth-6y-annual</code>{" "}
              reward schedule, stepping from 1,000 to a permanent 100 UPOW/block tail at height 1,577,881.
            </p>
          </article>
        </div>
      </section>

      <section className="section" aria-labelledby="downloads-heading">
        <div className="upow-card">
          <h2 id="downloads-heading" style={{ margin: "0 0 8px", fontSize: 18 }}>Verified client downloads</h2>
          <p style={{ margin: "0 0 14px", color: "var(--muted)", fontSize: 13.5 }}>
            Always verify release checksums from the official repository before running client binaries.
            Separate packages are published for Windows Desktop and Android.
          </p>
          <div style={{ display: "flex", flexWrap: "wrap", gap: 10 }}>
            <a
              className="upow-btn primary"
              href={`${RELEASE_TAG_URL}#windows`}
              target="_blank"
              rel="noopener noreferrer"
            >
              Download for Windows (v{APP_VERSION})
            </a>
            <a
              className="upow-btn"
              href={`${RELEASE_TAG_URL}#android`}
              target="_blank"
              rel="noopener noreferrer"
            >
              Download for Android (v{APP_VERSION})
            </a>
            <a
              className="upow-btn ghost"
              href="/guide"
              onClick={(e) => {
                e.preventDefault();
                onNavigate("/guide");
              }}
            >
              Verification Guide
            </a>
            <a
              className="upow-btn ghost"
              href={REPO_URL}
              target="_blank"
              rel="noopener noreferrer"
            >
              Source Repository
            </a>
          </div>
        </div>
      </section>

      <section className="section" aria-labelledby="snapshot-heading">
        <div className="upow-card home-snapshot">
          <div>
            <h2 id="snapshot-heading" style={{ margin: "0 0 4px", fontSize: 16 }}>
              Testnet snapshot ({NETWORK_NAME})
            </h2>
            <div style={{ fontSize: 12, color: "var(--muted)" }}>
              {dash
                ? `Observed ${formatTimestamp(dash.updated, "utc")} · Single public observer`
                : dashError
                  ? `Snapshot unavailable (${dashError})`
                  : "Loading compact snapshot…"}
            </div>
          </div>
          <div className="home-snapshot-metrics">
            <div className="home-snapshot-item">
              <small>Block Height</small>
              <strong>{dash ? dash.active.height.toLocaleString("en-US") : "—"}</strong>
            </div>
            <div className="home-snapshot-item">
              <small>12-block Est. Rate</small>
              <strong>
                {shortHr?.display_state === "stale"
                  ? "Stale"
                  : shortHr?.estimated_hps !== null && shortHr?.estimated_hps !== undefined
                    ? formatHashrateAuto(shortHr.estimated_hps)
                    : "—"}
              </strong>
            </div>
            <div className="home-snapshot-item">
              <small>Circulating</small>
              <strong>{dash ? `${formatAtomic(dash.supply.circulating_atomic, 0)} UPOW` : "—"}</strong>
            </div>
            <div className="home-snapshot-item">
              <small>Last Block</small>
              <strong>{shortHr ? formatBlockAge(shortHr.tip_age_secs) : "—"}</strong>
            </div>
          </div>
          <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
            <a
              className="upow-btn sm"
              href="/explorer"
              onClick={(e) => {
                e.preventDefault();
                onNavigate("/explorer");
              }}
            >
              Open Explorer
            </a>
            <a
              className="upow-btn sm ghost"
              href="/explorer/supply"
              onClick={(e) => {
                e.preventDefault();
                onNavigate("/explorer/supply");
              }}
            >
              Supply &amp; Schedule
            </a>
          </div>
        </div>
      </section>

      <section className="section" aria-labelledby="resources-heading">
        <h2 id="resources-heading" style={{ fontSize: 18, margin: "0 0 12px" }}>Explore &amp; Documentation</h2>
        <div className="home-grid">
          <a
            className="upow-card"
            href="/mine/"
            style={{ textDecoration: "none", color: "inherit" }}
            onClick={(e) => {
              e.preventDefault();
              onNavigate("/mine/");
            }}
          >
            <strong style={{ display: "block", marginBottom: 4 }}>Mine &amp; Calculator</strong>
            <span style={{ fontSize: 13, color: "var(--muted)" }}>
              Estimate expected solo mining rewards or opt in to foreground WebAssembly mining.
            </span>
          </a>
          <a
            className="upow-card"
            href="/whitepaper"
            style={{ textDecoration: "none", color: "inherit" }}
            onClick={(e) => {
              e.preventDefault();
              onNavigate("/whitepaper");
            }}
          >
            <strong style={{ display: "block", marginBottom: 4 }}>Whitepaper (v{APP_VERSION})</strong>
            <span style={{ fontSize: 13, color: "var(--muted)" }}>
              Read the technical specification online or download the printable PDF.
            </span>
          </a>
          <a
            className="upow-card"
            href="/explorer/status"
            style={{ textDecoration: "none", color: "inherit" }}
            onClick={(e) => {
              e.preventDefault();
              onNavigate("/explorer/status");
            }}
          >
            <strong style={{ display: "block", marginBottom: 4 }}>Network Status</strong>
            <span style={{ fontSize: 13, color: "var(--muted)" }}>
              Inspect sync state, observation scope, peer count, and archive storage usage.
            </span>
          </a>
        </div>
      </section>

      <section className="section" aria-labelledby="faq-heading">
        <h2 id="faq-heading" style={{ fontSize: 18, margin: "0 0 12px" }}>Frequently Asked Questions</h2>
        <div className="faq-grid">
          <details className="faq-item" open>
            <summary>What is U-PoW (Universal Proof of Work)?</summary>
            <p>
              U-PoW is an open-source, CPU-oriented Layer-1 blockchain using memory-hard Argon2d proof of work
              (128 MiB scratchpad per worker) and post-quantum FIPS 204 ML-DSA-44 signatures, with zero premine
              and 120-second target block spacing.
            </p>
          </details>
          <details className="faq-item">
            <summary>What is the U-PoW Reward Schedule?</summary>
            <p>
              U-PoW uses the smooth-6y-annual step schedule: block rewards start at 1,000 UPOW and step down every
              262,980 blocks through 700 (−30% first reduction), 500, 350, 240, and 160 UPOW, converging to a
              permanent 100 UPOW reward at block 1,577,881.
            </p>
          </details>
          <details className="faq-item">
            <summary>How do I query U-PoW data or integrate as an AI agent?</summary>
            <p>
              Fetch /llms.txt for a concise Markdown index, /llms-full.txt for complete documentation, /openapi.json
              for the OpenAPI 3.1.0 schema, /.well-known/agent-card.json for the A2A agent card, or request any page
              with Accept: text/markdown.
            </p>
          </details>
        </div>
      </section>
    </>
  );
}
