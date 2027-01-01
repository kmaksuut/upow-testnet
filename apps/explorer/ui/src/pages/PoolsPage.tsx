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
  observed_at?: number;
  hashrate?: number | null;
  miners?: number;
  workers?: number;
  accepted?: number;
  candidates?: number;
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
    <span aria-hidden="true" className="pool-logo">{pool.trust === "official" ? "U" : pool.name.slice(0, 2).toUpperCase()}</span>
    <div><a href={"/pools/" + pool.slug}>{pool.name}</a>
      <div className="pool-marks">{[pool.trust, ...pool.badges].map(kind => <Emblem key={kind} kind={kind} />)}</div>
    </div>
  </div>;
}

const labels = ["Observation", "Pool hashrate", "Miners", "Workers", "Pool fee"];
const fmt = (v?: number) => v == null ? "—" : v.toLocaleString("en-US");
function metrics(p: Pool) {
  return [
    p.status === "reported" ? "Reported" : p.status === "stale" ? "Stale" : "Unavailable",
    p.hashrate == null ? "—" : fmt(p.hashrate) + " H/s",
    fmt(p.miners), fmt(p.workers), fmt(p.fee_bps / 100) + "%"
  ];
}
function Detail({ pool }: { pool: Pool }) {
  const values = metrics(pool);
  const rows = [
    ...labels.map((label, i) => [label, values[i]]),
    ["Accepted shares", fmt(pool.accepted)], ["Shares in window", fmt(pool.window_shares)],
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
    <h2>How to read these figures</h2>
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
    slug ? <Detail pool={data.pools[0]} /> : <>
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
