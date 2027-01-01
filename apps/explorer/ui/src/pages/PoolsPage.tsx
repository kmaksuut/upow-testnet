import React, { useEffect, useState } from "react";
import "./pools.css";

type Trust = "official" | "verified" | "unverified";
type Badge = Trust | "sponsor" | "supporter";
interface Pool {
  slug: string;
  name: string;
  trust: Trust;
  badges: Badge[];
  status: "reported" | "stale" | "unavailable";
  pin: string | null;
  fee_bps: number;
  profiles?: string[];
  method?: string | null;
  minimum_atomic?: string | null;
  window_work?: string;
  record_limit?: number;
  history?: {at:number; hashrate:number|null; workers:number}[];
  observed_at?: number;
  hashrate?: number | null;
  miners?: number;
  workers?: number;
  accepted?: number;
  candidates?: number;
  round_effort_pct?: number;
  session_counts?: [number, number][];
  window_shares?: number;
}

const marks: Record<Badge, [string, string]> = {
  official: ["Official", "M3 6l5 4 4-7 4 7 5-4-2 12H5z M7 21h10"],
  verified: ["Verified", "M12 2l9 4v6q-1 6-9 10-8-4-9-10V6z M8 12l3 3 5-6"],
  unverified: ["Unverified", "M12 3a9 9 0 1 0 .01 0 M8 12h8"],
  sponsor: ["Sponsored", "M3 10h4l13-6v16L7 14H3z M7 14l2 6"],
  supporter: ["Supporter", "M12 21L4 13C-2 5 8 0 12 7 16 0 26 5 20 13Z"]
};

function Emblem({ kind }: { kind: Badge }) {
  return <span className={"pool-mark " + kind}>
    <svg aria-hidden="true" viewBox="0 0 24 24" width="15" height="15" stroke="currentColor"
      fill="none" strokeWidth="1.9" strokeLinejoin="round" strokeLinecap="round"><path d={marks[kind][1]} /></svg>
    {marks[kind][0]}
  </span>;
}

function Identity({ pool }: { pool: Pool }) {
  return <div className="pool-identity">
    <span aria-hidden="true" className="pool-logo">{pool.trust === "official" ?
      <svg viewBox="0 0 36 40" width="36" height="40" className="pool-crest">
        <path d="M18 1 34 7v13q0 10-16 19Q2 30 2 20V7Z" fill="#b45931"/>
        <path d="m18 4 13 5v11q0 8-13 16Q5 28 5 20V9Z" fill="#241b18" stroke="#f2ad78"/>
        <path d="M11 11v9q0 5 7 8 7-3 7-8v-9M18 9v9" fill="none" stroke="#ffbb87" strokeWidth="3"/>
      </svg> : pool.name.slice(0, 2).toUpperCase()}</span>
    <div><a href={"/pools/" + pool.slug}>{pool.name}</a>
      <div className="pool-profile">{pool.profiles?.join(" / ")}</div>
      {pool.observed_at && <time className="pool-profile" dateTime={new Date(pool.observed_at*1000).toISOString()}>
        {new Date(pool.observed_at*1000).toISOString().slice(11,19)} UTC</time>}
      <div className="pool-marks">{[pool.trust, ...pool.badges].map(kind => <Emblem key={kind} kind={kind} />)}</div>
    </div>
  </div>;
}

const labels = ["Observation", "Pool hashrate", "Miners", "Workers", "Pool fee", "Payout", "Effort"];
const fmt = (v?: number) => v == null ? "—" : v.toLocaleString("en-US");
function metrics(p: Pool) {
  return [
    p.status === "reported" ? "Reported" : p.status === "stale" ? "Stale" : "Unavailable",
    p.hashrate == null ? "—" : fmt(p.hashrate) + " H/s",
    fmt(p.miners), fmt(p.workers), fmt(p.fee_bps / 100) + "%", p.method ?? "-", p.round_effort_pct == null ? "-" : fmt(p.round_effort_pct) + "%"
  ];
}
function Detail({ pool }: { pool: Pool }) {
  const [page, setPage] = useState(0);
  const sessions = pool.session_counts ?? [];
  const pages = Math.max(1, Math.ceil(sessions.length / 20));
  const index = Math.min(page, pages - 1);
  const values = metrics(pool);
  const rows = [
    ...labels.map((label, i) => [label, values[i]]),
    ["Accepted shares", fmt(pool.accepted)], ["Shares in window", fmt(pool.window_shares)],
    ["Profiles", pool.profiles?.join(" / ") || "Ask the operator"],
    ["Minimum payout", pool.minimum_atomic == null ? "Unknown" : pool.minimum_atomic + " atomic units"],
    ["Block candidates", fmt(pool.candidates)], ["Reward maturity", "100 blocks"],
    ["Last sample (UTC)", pool.observed_at ? new Date(pool.observed_at * 1000).toISOString() : "No sample"],
    ["Pool identity", pool.pin ?? "Awaiting configuration"]
  ];
  return <>
    <a href="/pools">← All pools</a>
    <h1 tabIndex={-1}>{pool.name}</h1>
    <div className="pool-marks">{[pool.trust, ...pool.badges].map(kind => <Emblem kind={kind} key={kind} />)}</div>
    <dl className="pool-insights">{rows.map(([label, value]) =>
      <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
    {pool.trust === "official" && <p>The private pilot uses a common work window. The first empty-window
      job pays the configured fallback address. Verify it with the operator before connecting.
      Choose Mini for a phone or Standard for a desktop. Both require a pinned pool ID.</p>}
    {pool.history && pool.history.length > 1 && <details>
      <summary>Recent operator observations (up to one hour)</summary>
      <table className="upow-table">
        <thead><tr><th scope="col">UTC</th><th scope="col">Rate</th><th scope="col">Workers</th></tr></thead>
        <tbody>{pool.history.slice(-12).reverse().map(h => <tr key={h.at}>
          <th scope="row">{new Date(h.at * 1000).toISOString().slice(11,19)}</th>
          <td data-label="Rate">{h.hashrate == null ? "-" : fmt(h.hashrate) + " H/s"}</td>
          <td data-label="Workers">{fmt(h.workers)}</td></tr>)}</tbody>
      </table>
    </details>}
    <h2>Active workers</h2>
    {!pool.session_counts ? <p>Session reports unavailable.</p> : !sessions.length ?
      <p>No subscribed workers at the last observation.</p> : <>
      <p>Each row shows one session. Ranks change with each sample. Names and addresses stay private.</p>
      <table className="upow-table">
        <caption className="sr-only">Current sessions ranked by accepted shares</caption>
        <thead><tr><th scope="col">Rank</th><th scope="col">Accepted</th><th scope="col">Rejected</th></tr></thead>
        <tbody>{sessions.slice(index * 20, index * 20 + 20).map(([accepted, rejected], i) =>
          <tr key={i}><th scope="row">#{index * 20 + i + 1}</th>
            <td data-label="Accepted">{fmt(accepted)}</td><td data-label="Rejected">{fmt(rejected)}</td></tr>)}</tbody>
      </table>
      {pages > 1 && <nav aria-label="Worker pages">
        <button className="upow-btn" disabled={!index} onClick={() => setPage(index - 1)}>Previous</button>
        <span aria-live="polite"> {index + 1} / {pages} </span>
        <button className="upow-btn" disabled={index + 1 >= pages} onClick={() => setPage(index + 1)}>Next</button>
      </nav>}
    </>}
    <h2>How to read these figures</h2>
    <p>Round effort compares estimated work since the previous candidate with the expected work at each observed
      block target. It can exceed 100%. It cannot predict the next block. Incomplete rounds show a dash.</p>
    {pool.window_work && <p>The window covers up to {BigInt(pool.window_work).toLocaleString("en-US")} expected attempts
      or {fmt(pool.record_limit)} shares, whichever comes first.</p>}
    <p>Miners are distinct payout addresses in the current work window. Workers are subscribed sessions.
      Hashrate is estimated from accepted work. A candidate can still be rejected or orphaned.</p>
    <p>Shares measure contributions. Only payments included in the canonical chain count toward reward maturity.
      The operator must confirm connection details and the payout policy before you join.</p>
  </>;
}

export default function PoolsPage({ slug }: { slug?: string }) {
  const [data, setData] = useState<{ pools: Pool[]; contact: string | null }>();
  const [error, setError] = useState("");
  const [filter, setFilter] = useState("");
  useEffect(() => {
    setData(undefined);
    setError("");
    const ctl = new AbortController();
    let timer: number;
    async function load() {
      try {
        const res = await fetch("/api/pools" + (slug ? "/" + slug : ""), {cache:"no-store", signal: ctl.signal});
        if (!res.ok) throw new Error(res.status === 404 ? "Pool not found." : "Directory unavailable.");
        const result = await res.json();
        if (!ctl.signal.aborted) { setData(result); setError(""); }
      } catch (e) {
        if (!ctl.signal.aborted) { setData(undefined); setError(e instanceof Error ? e.message : "Unable to refresh."); }
      } finally {
        if (!ctl.signal.aborted) timer = window.setTimeout(load, document.hidden ? 60000 : 20000);
      }
    }
    void load();
    return () => { ctl.abort(); window.clearTimeout(timer); };
  }, [slug]);
  const matches = data?.pools.filter(p => p.name.toLowerCase().includes(filter.trim().toLowerCase())) ?? [];
  const rows = data?.pools.filter(p => p.trust === "official" || matches.includes(p)) ?? [];
  return <section className="pool-view">
    {error ? <p role="alert">{error} <a href="/pools">Open directory</a></p> :
    !data ? <p role="status">Loading mining pools…</p> :
    slug ? <Detail key={slug} pool={data.pools[0]} /> : <>
      <h1 tabIndex={-1}>Mining pools</h1>
      <p>Closed testnet · Operator reports expire after 60 seconds. A dash means no current data.</p>
      <label>Find a pool
        <input type="search" className="upow-input" value={filter} onChange={e => setFilter(e.target.value)} />
      </label>
      {matches.length === 0 && <p role="status">No matches. The official pool stays pinned.</p>}
      <table className="upow-table">
        <caption className="sr-only">Mining operators and recent observations</caption>
        <thead><tr><th scope="col">Pool</th>{labels.map(h => <th scope="col" key={h}>{h}</th>)}</tr></thead>
        <tbody>{rows.map(p => <tr key={p.slug}>
          <th scope="row"><Identity pool={p} /></th>
          {metrics(p).map((v,i) => <td data-label={labels[i]} key={labels[i]}>{v}</td>)}
        </tr>)}</tbody>
      </table>
      <h2>Listing and verification</h2>
      <p>Official identifies the project pool. Verified means a moderator reviewed the operator.
        Sponsorship and support are separate disclosures. None of these labels guarantees payment.</p>
      {data.contact ? <a href={"mailto:" + data.contact + "?subject=U-PoW%20pool%20application"}>Email a listing application</a>
        : <p>Listing applications are closed until a review mailbox is configured.</p>}
    </>}
  </section>;
}
