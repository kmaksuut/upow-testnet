import React, { useEffect, useMemo, useState } from "react";
import { APP_VERSION, NETWORK_NAME } from "@upow/network-model";
import { Download, ExternalLink, SafeMarkdown, extractToc } from "@upow/ui";
import type { DocPayload } from "../types";

interface DocsPageProps {
  kind: "guide" | "whitepaper";
}

export default function DocsPage({ kind }: DocsPageProps) {
  const [doc, setDoc] = useState<DocPayload | null>(null);
  const [err, setErr] = useState("");
  const [filter, setFilter] = useState("");

  useEffect(() => {
    let cancelled = false;
    setDoc(null);
    setErr("");
    setFilter("");
    const endpoint = kind === "guide" ? "/api/docs/guide" : "/api/docs/whitepaper";
    fetch(endpoint, { cache: "no-store" })
      .then(async (r) => {
        if (!r.ok) throw new Error(`HTTP ${r.status}`);
        return (await r.json()) as DocPayload;
      })
      .then((payload) => {
        if (!cancelled) setDoc(payload);
      })
      .catch((e) => {
        if (!cancelled) setErr(String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [kind]);

  const toc = useMemo(() => (doc ? extractToc(doc.markdown) : []), [doc]);
  const isWp = kind === "whitepaper";
  const pdfFilename = `upow-whitepaper-${APP_VERSION}.pdf`;

  return (
    <section className="section" aria-labelledby="docs-heading">
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "flex-start",
          flexWrap: "wrap",
          gap: 12,
          marginBottom: 16,
        }}
      >
        <div>
          <h1 id="docs-heading" tabIndex={-1} style={{ margin: 0, fontSize: 26 }}>
            {isWp ? "U-PoW Technical Whitepaper" : "Integration & Operator Guide"}
          </h1>
          <div style={{ fontSize: 12.5, color: "var(--muted)", marginTop: 4 }}>
            {isWp
              ? `Edition v${APP_VERSION} · ${NETWORK_NAME} · Read online or download PDF`
              : `Rendered from repository GUIDE.md · v${APP_VERSION} · ${NETWORK_NAME}`}
          </div>
        </div>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }} className="no-print">
          {isWp ? (
            <>
              <a className="upow-btn primary sm" href="/whitepaper.pdf" download={pdfFilename}>
                <Download size={14} />
                Download PDF (v{APP_VERSION})
              </a>
              <a className="upow-btn sm" href="/whitepaper.pdf" target="_blank" rel="noopener noreferrer">
                <ExternalLink size={14} />
                Open PDF
              </a>
            </>
          ) : (
            <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
              <label htmlFor="doc-filter-input" className="sr-only">
                Filter guide sections
              </label>
              <input
                id="doc-filter-input"
                type="search"
                className="upow-input"
                style={{ width: 220 }}
                placeholder="Filter guide sections…"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
              />
              {filter && (
                <button type="button" className="upow-btn sm ghost" onClick={() => setFilter("")}>
                  Clear
                </button>
              )}
            </div>
          )}
          <button type="button" className="upow-btn sm ghost" onClick={() => window.print()}>
            Print
          </button>
        </div>
      </div>

      {err ? (
        <div className="upow-card" role="alert" style={{ borderColor: "var(--bad)" }}>
          Could not load {isWp ? "whitepaper" : "guide"} ({err}).
          {isWp ? " The current edition PDF may still be available via the Download PDF link above." : ""}
        </div>
      ) : !doc ? (
        <div className="upow-card loading-fallback" role="status" style={{ minHeight: 600 }}>
          Loading {isWp ? "whitepaper" : "guide"}…
        </div>
      ) : (
        <div className="doc-layout">
          <details className="doc-toc-mobile upow-card">
            <summary style={{ cursor: "pointer", fontWeight: 600, fontSize: 13 }}>
              Contents ({toc.length})
            </summary>
            <nav aria-label="Document table of contents" style={{ marginTop: 8, display: "grid", gap: 2 }}>
              {toc.map((h) => (
                <a
                  key={h.id}
                  href={`#${h.id}`}
                  style={{
                    paddingLeft: (h.level - 1) * 10 + 4,
                    fontSize: 13,
                    color: "var(--muted)",
                    textDecoration: "none",
                    paddingTop: 3,
                    paddingBottom: 3,
                  }}
                >
                  {h.text}
                </a>
              ))}
            </nav>
          </details>

          <aside className="doc-toc" aria-label="Document table of contents">
            <div
              style={{
                fontSize: 11,
                fontWeight: 600,
                color: "var(--muted)",
                textTransform: "uppercase",
                letterSpacing: "0.05em",
                marginBottom: 8,
              }}
            >
              Contents
            </div>
            {toc.map((h) => (
              <a
                key={h.id}
                href={`#${h.id}`}
                style={{ paddingLeft: (h.level - 1) * 10 + 6 }}
              >
                {h.text}
              </a>
            ))}
          </aside>

          <div className="upow-card doc-prose">
            <SafeMarkdown markdown={doc.markdown} filterQuery={filter} />
          </div>
        </div>
      )}
    </section>
  );
}
