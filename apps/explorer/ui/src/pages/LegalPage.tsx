import React from "react";
import { APP_VERSION, NETWORK_NAME, REPO_URL } from "@upow/network-model";

export default function LegalPage() {
  return (
    <section className="section" aria-labelledby="legal-heading">
      <div className="upow-card doc-prose">
        <h1 id="legal-heading" tabIndex={-1} style={{ marginTop: 0, fontSize: 26 }}>
          Terms &amp; Privacy
        </h1>
        <p style={{ color: "var(--muted)", fontSize: 14, lineHeight: 1.6 }}>
          <strong>{NETWORK_NAME}</strong> (v{APP_VERSION}) is a public experimental test network.
          Testnet units carry zero monetary value. Mainnet is not launched.
        </p>
        <h2 style={{ fontSize: 18 }}>Key safety</h2>
        <p style={{ color: "var(--muted)", fontSize: 14, lineHeight: 1.6 }}>
          Never enter a private key, recovery passphrase, or wallet backup file into any website form.
          Optional key generation in the standalone browser miner executes locally in WebAssembly inside your browser.
        </p>
        <h2 style={{ fontSize: 18 }}>Privacy &amp; logging</h2>
        <p style={{ color: "var(--muted)", fontSize: 14, lineHeight: 1.6 }}>
          The explorer server omits search query parameters from request logs to avoid recording addresses or
          transaction IDs. No accounts, cookies, or third-party tracking scripts are used.
        </p>
        <p style={{ color: "var(--muted)", fontSize: 13 }}>
          Source code and security disclosures:{" "}
          <a href={REPO_URL} target="_blank" rel="noopener noreferrer" style={{ color: "var(--accent-strong)" }}>
            {REPO_URL}
          </a>
        </p>
      </div>
    </section>
  );
}
