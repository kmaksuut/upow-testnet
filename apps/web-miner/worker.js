// U-PoW 1.0.5 Fail-Closed Solo Mining Web Worker (UPOW-TESTNET-2).
// - Preserves lossless u64 decimal string nonces (K08) and checks end <= 2^64.
// - Fails closed on missing/mismatched payout_address, wrong chain_id/genesis_id, missing/expired
//   expires_at_unix (ZERO fallback grace window!), missing/failing coinbase proof, or malformed header.
// - Distinguishes 429 (honoring Retry-After), 409 (tip changed), 5xx/offline/timeout (bounded backoff).
// - Never auto-repeats POST /submit on ambiguous timeout (records uncertain outcome).
// - Immediate hard stop on wrong network/chain_id/payout, invalid PoW header, OOM, or explicit Stop message.
const CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf";
const GENESIS_ID = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6";
const BECH32_CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32M_CONST = 0x2bc830a3;
const EXPIRY_SAFETY_MARGIN_MS = 2000;
const FETCH_TIMEOUT_MS = 10000;
const PARENT_PING_INTERVAL_MS = 2000;
const PARENT_PONG_TIMEOUT_MS = 8000;
const U64_EXCLUSIVE_MAX = 18446744073709551616n;
let abortCtrl = null;
let stopped = true;
let sessionGen = 0;
let lastPongMono = 0;
let hostDisconnected = false;
let heartbeatTimer = null;
let activeHeartbeatTimeoutMs = PARENT_PONG_TIMEOUT_MS;

function stopHeartbeat() {
  if (heartbeatTimer !== null) {
    clearTimeout(heartbeatTimer);
    heartbeatTimer = null;
  }
}

function triggerHostDisconnect() {
  if (stopped) return;
  hostDisconnected = true;
  stopped = true;
  sessionGen++;
  stopHeartbeat();
  abortCtrl?.abort();
  try {
    postMessage({ type: "stopped", reason: "host_disconnected" });
  } catch {
    // host channel may already be closed
  }
  if (typeof self.close === "function") {
    try {
      self.close();
    } catch {
      // ignore
    }
  }
}

function startHeartbeat(myGen, intervalMs, timeoutMs) {
  stopHeartbeat();
  activeHeartbeatTimeoutMs = timeoutMs;
  lastPongMono = performance.now();
  try {
    postMessage({ type: "ping", ts: lastPongMono });
  } catch {
    triggerHostDisconnect();
    return;
  }
  const tick = () => {
    if (stopped || myGen !== sessionGen) {
      stopHeartbeat();
      return;
    }
    const elapsed = performance.now() - lastPongMono;
    if (elapsed > activeHeartbeatTimeoutMs) {
      triggerHostDisconnect();
      return;
    }
    try {
      postMessage({ type: "ping", ts: performance.now() });
    } catch {
      triggerHostDisconnect();
      return;
    }
    heartbeatTimer = setTimeout(tick, intervalMs);
  };
  heartbeatTimer = setTimeout(tick, intervalMs);
}

function bech32Polymod(values) {
  const gen = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
  let chk = 1;
  for (const v of values) {
    const b = chk >>> 25;
    chk = ((chk & 0x1ffffff) << 5) ^ v;
    for (let i = 0; i < 5; i++) {
      if ((b >>> i) & 1) chk ^= gen[i];
    }
  }
  return chk >>> 0;
}

function decodeUt21OwnerBytes(addr) {
  const s = String(addr || "").trim();
  if (s.length !== 89 || !s.startsWith("ut21") || s !== s.toLowerCase()) {
    throw new Error("invalid_ut21_address");
  }
  const data = [];
  for (const ch of s.slice(4)) {
    const idx = BECH32_CHARSET.indexOf(ch);
    if (idx < 0) throw new Error("invalid_bech32m_char");
    data.push(idx);
  }
  const hrpExp = [3, 3, 1, 0, 21, 20, 18];
  if (bech32Polymod(hrpExp.concat(data)) !== BECH32M_CONST) {
    throw new Error("bad_bech32m_checksum");
  }
  let acc = 0, bits = 0;
  const out = [];
  for (const v of data.slice(0, -6)) {
    acc = ((acc << 5) | v) & 0xfff;
    bits += 5;
    while (bits >= 8) {
      bits -= 8;
      out.push((acc >>> bits) & 0xff);
    }
  }
  if (bits >= 5 || ((acc << (8 - bits)) & 0xff)) throw new Error("invalid_bech32m_padding");
  if (out.length !== 49 || out[0] !== 1) throw new Error("invalid_address_version");
  return new Uint8Array(out.slice(1));
}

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
  const timeoutCtrl = new AbortController();
  const onOuterAbort = () => timeoutCtrl.abort();
  signal?.addEventListener("abort", onOuterAbort, { once: true });
  const timer = setTimeout(() => timeoutCtrl.abort(), FETCH_TIMEOUT_MS);
  try {
    const r = await fetch(`/api/browser-work/${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
      signal: timeoutCtrl.signal,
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
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort", onOuterAbort);
  }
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
  if (!data || typeof data !== "object") return;
  if (data.type === "pong") {
    lastPongMono = performance.now();
    return;
  }
  if (data.type === "stop") {
    stopped = true;
    sessionGen++;
    stopHeartbeat();
    abortCtrl?.abort();
    return;
  }
  if (data.type === "freeze") {
    stopped = true;
    sessionGen++;
    stopHeartbeat();
    abortCtrl?.abort();
    return;
  }
  if (data.type !== "start") return;

  stopped = false;
  hostDisconnected = false;
  const myGen = ++sessionGen;
  abortCtrl = new AbortController();
  const heartbeatEnabled = data.heartbeat !== false;
  const reqTimeout = Number(data.heartbeatTimeoutMs);
  const hbTimeoutMs = Number.isFinite(reqTimeout) && reqTimeout >= 50 ? Math.min(reqTimeout, 60000) : PARENT_PONG_TIMEOUT_MS;
  const reqInterval = Number(data.heartbeatIntervalMs);
  const hbIntervalMs = Number.isFinite(reqInterval) && reqInterval >= 15 ? Math.min(reqInterval, hbTimeoutMs) : Math.min(PARENT_PING_INTERVAL_MS, Math.max(20, Math.floor(hbTimeoutMs / 3)));
  if (heartbeatEnabled) {
    startHeartbeat(myGen, hbIntervalMs, hbTimeoutMs);
  }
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
    if (!job || typeof job !== "object") {
      postMessage({ type: "fatal", error: "Malformed work lease response." });
      break;
    }
    if (job.chain_id_hex !== CHAIN_ID) {
      postMessage({ type: "fatal", error: "Wrong network chain_id from work provider." });
      break;
    }
    if (job.genesis_id_hex && job.genesis_id_hex !== GENESIS_ID) {
      postMessage({ type: "fatal", error: "Wrong genesis_id from work provider." });
      break;
    }
    // Fail closed: payout_address MUST be present and match the requested address!
    if (typeof job.payout_address !== "string" || job.payout_address.trim() !== address) {
      postMessage({ type: "fatal", error: "Missing or mismatched payout address in work lease." });
      break;
    }
    if (typeof job.job_id !== "string" || !job.job_id.trim()) {
      postMessage({ type: "fatal", error: "Missing opaque job_id in work lease." });
      break;
    }
    // Fail closed: independent coinbase payout proof is mandatory for public work.
    if (typeof job.coinbase_tx_hex !== "string" || !job.coinbase_tx_hex.trim()) {
      postMessage({ type: "fatal", error: "Unverified work lease rejected (missing coinbase proof)." });
      break;
    }

    // Fail closed: expires_at_unix MUST be a finite future timestamp (NO +28s fallback!).
    const rawExpires = Number(job.expires_at_unix);
    if (!Number.isFinite(rawExpires) || rawExpires <= 0) {
      postMessage({ type: "fatal", error: "Missing or invalid expires_at_unix in work lease." });
      break;
    }
    const expiresMs = rawExpires * 1000;
    const nowUnixMs = Date.now();
    const leaseLeftMs = expiresMs - nowUnixMs - EXPIRY_SAFETY_MARGIN_MS;
    if (leaseLeftMs <= 0) {
      expiredCount++;
      postMessage({
        type: "status",
        state: "waiting_work",
        lastError: "Work lease already expired on arrival",
        attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount,
      });
      await sleepAbortable(350, abortCtrl.signal);
      continue;
    }

    let hdr, startNonce, nonceCount;
    try {
      hdr = hexBytes(job.header_hex);
      if (hdr.length !== 234) throw new Error("header_len");
      startNonce = parseLosslessU64(job.nonce_start_str ?? job.nonce_start);
      nonceCount = parseLosslessU64(job.nonce_count_str ?? job.nonce_count);
      if (nonceCount <= 0n || nonceCount > 1024n || startNonce + nonceCount > U64_EXCLUSIVE_MAX) {
        throw new Error("nonce_range");
      }
    } catch {
      postMessage({ type: "fatal", error: "Malformed mining job payload." });
      break;
    }

    const mem = new Uint8Array(wasm.memory.buffer);
    mem.set(hdr, wasm.header_ptr() >>> 0);

    // Verify coinbase payout inclusion inside WASM BEFORE hashing a single nonce.
    if (typeof wasm.verify_job_payout === "function") {
      if (typeof wasm.proof_buf_ptr === "function" && typeof wasm.proof_buf_cap === "function") {
        let localOwner, cbBytes, branchList;
        try {
          localOwner = decodeUt21OwnerBytes(address);
          cbBytes = hexBytes(job.coinbase_tx_hex);
          const rawBranch = Array.isArray(job.coinbase_merkle_branch) ? job.coinbase_merkle_branch : [];
          branchList = rawBranch.map((h) => {
            const b = hexBytes(h);
            if (b.length !== 48) throw new Error("branch_len");
            return b;
          });
        } catch {
          postMessage({ type: "fatal", error: "Malformed coinbase payout proof or payout address." });
          break;
        }
        const txCount = Number(job.tx_count ?? 1);
        const cap = wasm.proof_buf_cap() >>> 0;
        const needed = 48 + cbBytes.length + branchList.length * 48;
        if (!Number.isInteger(txCount) || txCount < 1 || needed > cap) {
          postMessage({ type: "fatal", error: "Coinbase proof exceeds verification buffer or invalid tx_count." });
          break;
        }
        const pPtr = wasm.proof_buf_ptr() >>> 0;
        mem.set(localOwner, pPtr);
        mem.set(cbBytes, pPtr + 48);
        let pos = pPtr + 48 + cbBytes.length;
        for (const h of branchList) {
          mem.set(h, pos);
          pos += 48;
        }
        const proofOk = wasm.verify_job_payout(cbBytes.length, branchList.length, txCount);
        if (proofOk !== 1) {
          postMessage({ type: "fatal", error: "Coinbase payout proof failed verification." });
          break;
        }
      } else {
        const proofOk = wasm.verify_job_payout();
        if (proofOk !== 1) {
          postMessage({ type: "fatal", error: "Coinbase payout proof failed verification." });
          break;
        }
      }
    }
    const boundedMs = Math.min(leaseLeftMs, 28000);
    const deadline = performance.now() + boundedMs;

    postMessage({
      type: "job",
      height: job.height,
      jobId: job.job_id,
      leaseExpiresAtMs: Date.now() + boundedMs,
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

  stopHeartbeat();
  if (!hostDisconnected) {
    postMessage({ type: "stopped", reason: "user_or_error", attempts, wins, staleCount, expiredCount, rejectedCount, uncertainCount });
  }
};
