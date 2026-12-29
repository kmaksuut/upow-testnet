"use strict";
const CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf";
const GENESIS_ID = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6";
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function request(route, body) {
  const response = await fetch("/api/browser-work/" + route, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    signal: AbortSignal.timeout(15000),
    redirect: "error",
    cache: "no-store",
  });
  if (response.status === 409) return null;
  if (!response.ok) {
    const msgs = {
      400: "Invalid address or candidate.",
      403: "Cross-origin or unauthorized browser work request.",
      429: "Provider busy. Backing off — try again shortly.",
    };
    throw Error(msgs[response.status] || "Work provider unavailable. Check node synchronization.");
  }
  return response.json();
}

function parseLosslessU64(val) {
  const s = String(val ?? "");
  if (!/^(0|[1-9][0-9]{0,19})$/.test(s)) throw Error("Invalid unsigned decimal nonce.");
  const n = BigInt(s);
  if (n < 0n || n >= 2n ** 64n) throw Error("Nonce out of uint64 range.");
  return n;
}

function check(job, address) {
  const h = job.header_hex;
  const ns = parseLosslessU64(job.nonce_start_str ?? job.nonce_start);
  const nc = parseLosslessU64(job.nonce_count_str ?? job.nonce_count);
  if (
    job.chain_id_hex !== CHAIN_ID ||
    job.genesis_id_hex !== GENESIS_ID ||
    job.payout_address !== address ||
    !/^[a-f0-9]{468}$/.test(h) ||
    h.slice(4, 68) !== CHAIN_ID ||
    h.slice(100, 196) !== job.parent_id_hex ||
    h.slice(388, 452) !== job.expected_target_hex ||
    !Number.isSafeInteger(job.height) ||
    nc < 1n || nc > 1024n ||
    ns + nc > 2n ** 64n ||
    !Number.isSafeInteger(job.expires_at_unix) ||
    job.expires_at_unix * 1000 <= Date.now() ||
    job.expires_at_unix * 1000 > Date.now() + 125000
  ) {
    throw Error("Invalid or expired work lease. Verify your clock and provider.");
  }
  const bytes = Uint8Array.from(h.match(/../g), (x) => parseInt(x, 16));
  if (new DataView(bytes.buffer).getBigUint64(34, true) !== BigInt(job.height)) {
    throw Error("Inconsistent block height in leased header.");
  }
  return { bytes, nonceStart: ns, nonceCount: Number(nc) };
}

async function loadWasm() {
  const url = "/mine/miner.wasm";
  if (typeof WebAssembly.instantiateStreaming === "function") {
    try {
      return await WebAssembly.instantiateStreaming(fetch(url), {});
    } catch {
      // Fall back to arrayBuffer() when MIME or streaming fails
    }
  }
  const resp = await fetch(url);
  if (!resp.ok) throw Error("Failed to download miner WASM module.");
  const buf = await resp.arrayBuffer();
  return WebAssembly.instantiate(buf, {});
}

async function mine({ address, duty }) {
  if (![25, 50, 75].includes(duty)) throw Error("Invalid duty setting.");
  const result = await loadWasm();
  const wasm = result.instance.exports;
  const start = performance.now();
  let attempts = 0;
  let wins = 0;
  while (true) {
    const job = await request("lease", { payout_address: address, nonce_span: 64, lease_secs: 30 });
    if (!job) {
      await wait(1000);
      continue;
    }
    const { bytes, nonceStart, nonceCount } = check(job, address);
    new Uint8Array(wasm.memory.buffer, wasm.header_ptr(), 234).set(bytes);
    postMessage({ height: job.height, status: "Mining · " + duty + "% duty · One worker" });
    for (let i = 0; i < nonceCount && Date.now() < job.expires_at_unix * 1000; i++) {
      const nonce = nonceStart + BigInt(i);
      const before = performance.now();
      const found = wasm.attempt(nonce);
      const elapsed = performance.now() - before;
      if (found === -2) throw Error("Could not allocate 128 MiB Argon2d workspace.");
      if (found === -3) throw Error("Chain ID mismatch (expected UPOW-TESTNET-2).");
      if (found < 0) throw Error("Proof engine rejected the header or target.");
      attempts++;
      postMessage({ attempts, rate: ((attempts * 1000) / (performance.now() - start)).toFixed(2) });
      if (found === 1 && Date.now() < job.expires_at_unix * 1000) {
        const reply = await request("submit", { job_id: job.job_id, nonce_str: String(nonce), nonce: String(nonce) });
        if (reply?.status === "committed") wins++;
        postMessage({
          wins,
          receipt: "Block height " + job.height + " · " + (reply?.status || "expired") + " · Check the explorer for inclusion.",
        });
        await wait(Math.max(500, elapsed * (100 / duty - 1)));
        break;
      }
      await wait(Math.max(15, elapsed * (100 / duty - 1)));
    }
  }
}

self.onmessage = ({ data }) => {
  self.onmessage = null;
  mine(data).catch((err) => postMessage({ error: "Stopped · " + err.message }));
};
