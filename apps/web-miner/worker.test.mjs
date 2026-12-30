// Automated fail-closed unit tests for apps/web-miner/worker.js (zero real hashing/network).
// Proves:
//   - Expired lease -> 0 wasm.attempt calls, 0 submit POST calls
//   - Missing payout_address -> 0 wasm.attempt calls, 0 submit POST calls
//   - Missing coinbase_tx_hex proof -> 0 wasm.attempt calls, 0 submit POST calls
//   - Wrong chain_id_hex / genesis_id_hex -> 0 wasm.attempt calls, 0 submit POST calls
//   - Nonce range crossing 2^64 -> 0 wasm.attempt calls, 0 submit POST calls
//   - Valid lease with mocked candidate -> calls attempt once, submits once with exact nonce_str
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const WORKER_SRC = fs.readFileSync(path.join(HERE, "worker.js"), "utf8");
const CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf";
const GENESIS_ID = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6";
const PAYOUT = "ut21q8ph8ccf6rsp5tjhgycpaam0faxn3fszcf96kvesqls3843kzyadkjsy5ree43auumpmv7st7wltlusdpkapp";
const DUMMY_HDR = "00".repeat(234);

async function runWorkerScenario(
  leasePayload,
  {
    attemptReturn = 0,
    submitResp = { status: "committed" },
    verifyPayoutReturn = 1,
    heartbeat = false,
    heartbeatTimeoutMs = 90,
    replyToPing = true,
    advancePerfPerTickMs = 0,
  } = {}
) {
  const messages = [];
  const fetchCalls = [];
  let attemptCalls = 0;
  let closed = false;
  let pingCount = 0;
  let nowUnixMs = 1_800_000_000_000;
  let perfNowMs = 0;
  const memBuf = new ArrayBuffer(1024);

  const mockWasmExports = {
    memory: { buffer: memBuf },
    header_ptr: () => 0,
    verify_job_payout: () => verifyPayoutReturn,
    attempt: (_nonce) => {
      attemptCalls++;
      return attemptReturn;
    },
  };

  let stopAfterFirstPost = false;
  let ticks = 0;
  const sandbox = {
    console,
    Uint8Array,
    ArrayBuffer,
    BigInt,
    Number,
    String,
    Math,
    Object,
    Error,
    Promise,
    AbortController,
    Date: { now: () => nowUnixMs },
    performance: { now: () => perfNowMs },
    setTimeout: (fn, ms) => {
      if (heartbeat && advancePerfPerTickMs > 0) {
        perfNowMs += advancePerfPerTickMs;
      }
      ticks++;
      if (!heartbeat && stopAfterFirstPost && ms >= 300) {
        sandbox.self.onmessage({ data: { type: "stop" } });
      }
      if (ticks > 20) {
        sandbox.self.onmessage({ data: { type: "stop" } });
      }
      return setImmediate(fn);
    },
    clearTimeout: (id) => clearImmediate(id),
    WebAssembly: {
      instantiateStreaming: async () => ({ instance: { exports: mockWasmExports } }),
      instantiate: async () => ({ instance: { exports: mockWasmExports } }),
    },
    fetch: async (url, init) => {
      if (url === "/mine/miner.wasm") {
        return { ok: true, status: 200, clone: () => ({}), arrayBuffer: async () => new ArrayBuffer(8) };
      }
      fetchCalls.push({ url, body: init?.body ? JSON.parse(init.body) : null });
      if (url.endsWith("/lease")) {
        stopAfterFirstPost = true;
        return {
          ok: true,
          status: 200,
          headers: { get: () => null },
          json: async () => leasePayload,
        };
      }
      if (url.endsWith("/submit")) {
        return {
          ok: true,
          status: 200,
          headers: { get: () => null },
          json: async () => submitResp,
        };
      }
      throw new Error("unexpected fetch " + url);
    },
    postMessage: (msg) => {
      messages.push(msg);
      if (msg.type === "ping") {
        pingCount++;
        if (replyToPing) {
          sandbox.self.onmessage({ data: { type: "pong", ts: msg.ts } });
        }
        return;
      }
      if (msg.type === "fatal" || msg.type === "candidate") {
        sandbox.self.onmessage({ data: { type: "stop" } });
      }
    },
    self: {
      close: () => {
        closed = true;
      },
    },
  };

  vm.createContext(sandbox);
  vm.runInContext(WORKER_SRC, sandbox);

  await sandbox.self.onmessage({
    data: {
      type: "start",
      address: PAYOUT,
      duty: 50,
      heartbeat,
      heartbeatTimeoutMs,
      heartbeatIntervalMs: 20,
    },
  });

  const submitCalls = fetchCalls.filter((c) => c.url.endsWith("/submit"));
  return { messages, fetchCalls, submitCalls, attemptCalls, closed, pingCount };
}

function validBaseJob(overrides = {}) {
  return {
    job_id: "job-opaque-1",
    chain_id_hex: CHAIN_ID,
    genesis_id_hex: GENESIS_ID,
    payout_address: PAYOUT,
    coinbase_tx_hex: "aa",
    header_hex: DUMMY_HDR,
    height: 741,
    nonce_start_str: "100",
    nonce_count_str: "2",
    expires_at_unix: 1_800_000_030,
    ...overrides,
  };
}

// 1. Expired lease -> 0 attempts, 0 submissions
{
  const r = await runWorkerScenario(validBaseJob({ expires_at_unix: 1_799_999_999 }));
  assert.equal(r.attemptCalls, 0, "expired lease must invoke 0 attempts");
  assert.equal(r.submitCalls.length, 0, "expired lease must invoke 0 submits");
}

// 2. Missing expires_at_unix -> 0 attempts, 0 submissions (no +28s fallback!)
{
  const r = await runWorkerScenario(validBaseJob({ expires_at_unix: 0 }));
  assert.equal(r.attemptCalls, 0, "missing expires_at_unix must invoke 0 attempts");
  assert.equal(r.submitCalls.length, 0);
  assert.ok(r.messages.some((m) => m.type === "fatal"));
}

// 3. Missing payout_address -> 0 attempts, 0 submissions
{
  const r = await runWorkerScenario(validBaseJob({ payout_address: "" }));
  assert.equal(r.attemptCalls, 0, "missing payout_address must invoke 0 attempts");
  assert.equal(r.submitCalls.length, 0);
  assert.ok(r.messages.some((m) => m.type === "fatal"));
}

// 4. Missing coinbase proof -> 0 attempts, 0 submissions
{
  const r = await runWorkerScenario(validBaseJob({ coinbase_tx_hex: "" }));
  assert.equal(r.attemptCalls, 0, "missing coinbase proof must invoke 0 attempts");
  assert.equal(r.submitCalls.length, 0);
  assert.ok(r.messages.some((m) => m.type === "fatal"));
}

// 5. Failing coinbase proof verification in WASM -> 0 attempts, 0 submissions
{
  const r = await runWorkerScenario(validBaseJob(), { verifyPayoutReturn: 0 });
  assert.equal(r.attemptCalls, 0, "failing coinbase proof must invoke 0 attempts");
  assert.equal(r.submitCalls.length, 0);
  assert.ok(r.messages.some((m) => m.type === "fatal"));
}

// 6. Wrong chain_id / genesis_id -> 0 attempts, 0 submissions
{
  const r = await runWorkerScenario(validBaseJob({ chain_id_hex: "00".repeat(32) }));
  assert.equal(r.attemptCalls, 0);
  assert.equal(r.submitCalls.length, 0);
}

// 7. Nonce range crossing 2^64 -> 0 attempts, 0 submissions
{
  const r = await runWorkerScenario(validBaseJob({ nonce_start_str: "18446744073709551615", nonce_count_str: "2" }));
  assert.equal(r.attemptCalls, 0);
  assert.equal(r.submitCalls.length, 0);
}

// 8. Valid lease ending exactly at 2^64 with winning candidate -> 1 attempt, 1 submit with lossless u64::MAX!
{
  const r = await runWorkerScenario(
    validBaseJob({ nonce_start_str: "18446744073709551615", nonce_count_str: "1" }),
    { attemptReturn: 1 }
  );
  assert.equal(r.attemptCalls, 1);
  assert.equal(r.submitCalls.length, 1);
  assert.equal(r.submitCalls[0].body.nonce_str, "18446744073709551615");
  assert.ok(r.messages.some((m) => m.type === "candidate" && m.outcome === "committed"));
}

// 9. Background tab alive (pong replies active) -> keeps mining and submits normally
{
  const r = await runWorkerScenario(validBaseJob({ nonce_count_str: "1" }), {
    attemptReturn: 1,
    heartbeat: true,
    heartbeatTimeoutMs: 120,
    replyToPing: true,
    advancePerfPerTickMs: 25,
  });
  assert.equal(r.closed, false, "alive tab replying with pong must not self-close");
  assert.equal(r.attemptCalls, 1);
  assert.equal(r.submitCalls.length, 1);
  assert.ok(r.messages.some((m) => m.type === "candidate" && m.outcome === "committed"));
}

// 10. Closed/frozen host (no pong replies) -> self-stops with host_disconnected and calls self.close()
{
  const r = await runWorkerScenario(validBaseJob({ nonce_count_str: "16" }), {
    attemptReturn: 0,
    heartbeat: true,
    heartbeatTimeoutMs: 60,
    replyToPing: false,
    advancePerfPerTickMs: 25,
  });
  assert.equal(r.closed, true, "disconnected host must trigger self.close()");
  assert.ok(r.pingCount >= 1, "worker must emit ping before declaring host disconnected");
  assert.ok(
    r.messages.some((m) => m.type === "stopped" && m.reason === "host_disconnected"),
    "worker must emit stopped reason host_disconnected"
  );
  assert.equal(r.submitCalls.length, 0);
}

console.log("WEB_MINER_WORKER_TESTS_OK (10/10 passed)");
