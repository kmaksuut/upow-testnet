// U-PoW 1.0.3 Resilient Solo Mining Web Worker (UPOW-TESTNET-2).
// - Preserves lossless u64 decimal string nonces (K08).
// - Distinguishes 429 (honoring Retry-After), 409 (tip changed), 5xx/offline/timeout (bounded backoff 1,2,4,8,16,30s + jitter).
// - Never auto-repeats POST /submit on ambiguous timeout (records uncertain outcome).
// - Immediate hard stop on wrong network/chain_id/payout, invalid PoW header, OOM, or explicit Stop message.
const CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf";
let abortCtrl = null;
let stopped = true;
let sessionGen = 0;

function sleepAbortable(ms, signal) {
  return new Promise((resolve) => {
    if (signal?.aborted) return resolve();
    const t = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(t);
      resolve();
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

function backoffMs(attempt, retryAfterHeader) {
  const ra = Number.parseInt(retryAfterHeader || "", 10);
  const baseTable = [1000, 2000, 4000, 8000, 16000, 30000];
  const base = baseTable[Math.min(attempt, baseTable.length - 1)];
  const jitter = Math.floor(Math.random() * 400);
  const minServer = Number.isFinite(ra) && ra > 0 ? Math.min(ra * 1000, 60000) : 0;
  return Math.max(base + jitter, minServer);
}

async function postWork(path, body, signal) {
  const r = await fetch(`/api/browser-work/${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    signal,
    cache: "no-store",
  });
  const retryAfter = r.headers.get("Retry-After");
  let data = {};
  try {
    data = await r.json();
  } catch {
    data = {};
  }
  return { status: r.status, ok: r.ok, data, retryAfter };
}

function hexBytes(hex) {
  if (typeof hex !== "string" || hex.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hex)) {
    throw new Error("invalid_hex");
  }
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

function parseLosslessU64(val) {
  const s = String(val ?? "").trim();
  if (!/^\d+$/.test(s)) throw new Error("invalid_nonce_str");
  const n = BigInt(s);
  if (n < 0n || n > 18446744073709551615n) throw new Error("nonce_out_of_range");
  return n;
}

async function loadMinerWasm() {
  const resp = await fetch("/mine/miner.wasm", { cache: "no-store" });
  if (!resp.ok) throw new Error(`wasm_http_${resp.status}`);
  if (WebAssembly.instantiateStreaming) {
    try {
      return (await WebAssembly.instantiateStreaming(resp.clone(), {})).instance.exports;
    } catch {
      // Fallback for proxies omitting application/wasm
    }
  }
  return (await WebAssembly.instantiate(await resp.arrayBuffer(), {})).instance.exports;
}

self.onmessage = async ({ data }) => {
  if (data.type === "stop") {
    stopped = true;
    sessionGen++;
    abortCtrl?.abort();
    return;
  }
  if (data.type === "freeze") {
    abortCtrl?.abort();
    return;
  }
  if (data.type !== "start") return;

  stopped = false;
  const myGen = ++sessionGen;
  abortCtrl = new AbortController();
  const duty = Math.min(85, Math.max(10, Number(data.duty) || 50));
  const address = String(data.address || "").trim();

  let wasm;
  try {
    wasm = await loadMinerWasm();
  } catch (e) {
    if (myGen === sessionGen) {
      postMessage({ type: "fatal", error: "Failed to load Argon2d WebAssembly worker.", detail: String(e) });
    }
    return;
  }

  let attempts = 0;
  let wins = 0;
  let staleCount = 0;
  let expiredCount = 0;
  let rejectedCount = 0;
  let uncertainCount = 0;
  let retryAttempt = 0;
  const startedAt = performance.now();

  while (!stopped && myGen === sessionGen) {
    if (abortCtrl.signal.aborted) {
      abortCtrl = new AbortController();
    }
    if (attempts === 0 && retryAttempt === 0) {
      postMessage({ type: "status", state: "leasing", lastError: "" });
    }
    const reqStart = performance.now();
    let res;
    try {
      res = await postWork(
        "lease",
        { payout_address: address, nonce_span: 64, lease_secs: 30 },
        abortCtrl.signal
      );
    } catch (e) {
      if (stopped || myGen !== sessionGen) break;
      const delay = backoffMs(retryAttempt++, null);
      postMessage({
        type: "status",
        state: "reconnecting",
        lastError: "Network timeout or offline",
        nextRetryMs: delay,
        attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount,
      });
      await sleepAbortable(delay, abortCtrl.signal);
      continue;
    }

    if (stopped || myGen !== sessionGen) break;
    const latencyMs = Math.round(performance.now() - reqStart);

    if (res.status === 429) {
      const delay = backoffMs(retryAttempt++, res.retryAfter);
      postMessage({
        type: "status",
        state: "reconnecting",
        lastError: res.data?.error || "Rate limited (429)",
        nextRetryMs: delay,
        latencyMs,
        attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount,
      });
      await sleepAbortable(delay, abortCtrl.signal);
      continue;
    }
    if (res.status === 409) {
      expiredCount++;
      postMessage({
        type: "status",
        state: "waiting_work",
        lastError: res.data?.error || "Tip changed (409)",
        nextRetryMs: 400,
        latencyMs,
        attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount,
      });
      await sleepAbortable(400, abortCtrl.signal);
      continue;
    }
    if (res.status >= 500) {
      const delay = backoffMs(retryAttempt++, res.retryAfter);
      const reason = res.data?.reason || res.data?.error || `Provider busy (${res.status})`;
      const uiState = reason === "no_connected_peers" ? "waiting_peers"
        : reason === "syncing_candidate_branch" ? "syncing"
        : "reconnecting";
      postMessage({
        type: "status",
        state: uiState,
        lastError: reason,
        nextRetryMs: delay,
        latencyMs,
        attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount,
      });
      await sleepAbortable(delay, abortCtrl.signal);
      continue;
    }
    if (!res.ok) {
      postMessage({
        type: "fatal",
        error: res.data?.error || `Rejected (${res.status})`,
        detail: res.data?.detail || "",
      });
      break;
    }

    retryAttempt = 0;
    const job = res.data;
    if (job.chain_id_hex !== CHAIN_ID) {
      postMessage({ type: "fatal", error: "Wrong network chain_id from work provider." });
      break;
    }
    if (job.payout_address && job.payout_address !== address) {
      postMessage({ type: "fatal", error: "Provider returned mismatched payout address." });
      break;
    }

    let hdr, startNonce, nonceCount;
    try {
      hdr = hexBytes(job.header_hex);
      if (hdr.length !== 234) throw new Error("header_len");
      startNonce = parseLosslessU64(job.nonce_start_str ?? job.nonce_start);
      nonceCount = parseLosslessU64(job.nonce_count_str ?? job.nonce_count);
    } catch {
      postMessage({ type: "fatal", error: "Malformed mining job payload." });
      break;
    }

    const mem = new Uint8Array(wasm.memory.buffer);
    mem.set(hdr, wasm.header_ptr() >>> 0);
    const expiresMs = (Number(job.expires_at_unix) || 0) * 1000;
    const nowUnixMs = Date.now();
    const leaseLeftMs = expiresMs > nowUnixMs ? expiresMs - nowUnixMs : 28000;
    const deadline = performance.now() + Math.min(leaseLeftMs, 28000);

    postMessage({
      type: "job",
      height: job.height,
      jobId: job.job_id,
      leaseExpiresAtMs: Date.now() + Math.min(leaseLeftMs, 28000),
      latencyMs,
      provider: job.source_node_id || "default",
    });

    let foundNonce = null;
    for (let i = 0n; i < nonceCount && !stopped && myGen === sessionGen && !abortCtrl.signal.aborted; i++) {
      if (performance.now() >= deadline) {
        expiredCount++;
        break;
      }
      const nonce = startNonce + i;
      const t0 = performance.now();
      const code = wasm.attempt(nonce);
      const elapsed = Math.max(1, performance.now() - t0);
      attempts++;

      if (code === -2) {
        postMessage({ type: "fatal", error: "Insufficient memory for 128 MiB Argon2d workspace." });
        stopped = true;
        break;
      }
      if (code === -3) {
        postMessage({ type: "fatal", error: "Wrong network chain_id inside WASM worker." });
        stopped = true;
        break;
      }
      if (code < 0) {
        postMessage({ type: "fatal", error: "Invalid header inside WASM worker." });
        stopped = true;
        break;
      }
      if (code === 1) {
        foundNonce = nonce;
        break;
      }

      const hps = attempts / Math.max(0.001, (performance.now() - startedAt) / 1000);
      postMessage({
        type: "progress",
        state: "mining",
        attempts,
        hps,
        wins,
        staleCount,
        expiredCount,
        rejectedCount,
        uncertainCount,
        height: job.height,
        latencyMs,
      });

      const restMs = Math.max(10, Math.round(elapsed * ((100 - duty) / duty)));
      await sleepAbortable(restMs, abortCtrl.signal);
    }

    if (stopped || myGen !== sessionGen) break;
    if (foundNonce !== null) {
      // NEVER auto-repeat submit POST on timeout (records uncertain outcome).
      try {
        const sub = await postWork(
          "submit",
          { job_id: job.job_id, nonce_str: foundNonce.toString() },
          abortCtrl.signal
        );
        const st = sub.data?.status || "";
        if (sub.ok && (st === "committed" || st === "already_committed")) {
          if (st === "committed") wins++;
          postMessage({ type: "candidate", outcome: st, height: job.height, nonceStr: foundNonce.toString(), wins });
        } else if (st === "stale_job" || st === "lease_expired" || st === "expired_or_unknown_job") {
          staleCount++;
          postMessage({ type: "candidate", outcome: st, height: job.height, nonceStr: foundNonce.toString(), staleCount });
        } else {
          rejectedCount++;
          postMessage({ type: "candidate", outcome: st || `http_${sub.status}`, height: job.height, nonceStr: foundNonce.toString(), rejectedCount });
        }
      } catch {
        uncertainCount++;
        postMessage({ type: "candidate", outcome: "outcome_unknown", height: job.height, nonceStr: foundNonce.toString(), uncertainCount });
      }
    }
  }

  postMessage({ type: "stopped", attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount });
};
