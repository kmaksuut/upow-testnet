// Verify freshly built WASM outputs match shipped binaries & pass runtime tests (R10).
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..");

function sha256(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

function getArg(flag, fallback) {
  const idx = process.argv.indexOf(flag);
  if (idx >= 0 && idx + 1 < process.argv.length) return process.argv[idx + 1];
  return fallback;
}

const requireMatch = process.argv.includes("--require-match");
const walletFresh = getArg("--wallet-wasm", "");
const minerFresh = getArg("--miner-wasm", "");
const walletShipped = join(repo, "apps/web-wallet/keys.wasm");
const minerShipped = join(repo, "apps/web-miner/miner.wasm");

const report = { wallet: {}, miner: {} };

for (const [label, fresh, shipped] of [
  ["wallet", walletFresh, walletShipped],
  ["miner", minerFresh, minerShipped],
]) {
  const shippedBuf = await readFile(shipped);
  report[label].shipped_path = shipped;
  report[label].shipped_bytes = shippedBuf.length;
  report[label].shipped_sha256 = sha256(shippedBuf);
  if (fresh && existsSync(fresh)) {
    const freshBuf = await readFile(fresh);
    report[label].fresh_path = fresh;
    report[label].fresh_bytes = freshBuf.length;
    report[label].fresh_sha256 = sha256(freshBuf);
    report[label].byte_identical = shippedBuf.equals(freshBuf);
  } else {
    report[label].fresh_path = null;
    report[label].byte_identical = null;
  }
}

// Run wallet WASM test against freshly built module if supplied, else shipped.
const env = { ...process.env };
if (walletFresh && existsSync(walletFresh)) {
  env.UPOW_KEYS_WASM_PATH = walletFresh;
}
execFileSync(process.execPath, [join(repo, "apps/web-wallet/keys.test.mjs")], {
  env,
  stdio: "inherit",
});

// Verify miner WASM exports & instantiates cleanly if present.
const targetMiner = minerFresh && existsSync(minerFresh) ? minerFresh : minerShipped;
const minerBuf = await readFile(targetMiner);
const minerMod = await WebAssembly.compile(minerBuf);
const minerExports = WebAssembly.Module.exports(minerMod).map((e) => e.name).sort();
report.miner.tested_exports = minerExports;
const { exports: miner } = await WebAssembly.instantiate(minerMod, {});
for (const name of ["attempt", "header_ptr", "proof_buf_ptr", "proof_buf_cap", "verify_job_payout"]) {
  if (typeof miner[name] !== "function") throw new Error("missing miner export " + name);
}
const header = miner.header_ptr() >>> 0;
const proof = miner.proof_buf_ptr() >>> 0;
const capacity = miner.proof_buf_cap() >>> 0;
if (!(miner.memory instanceof WebAssembly.Memory) || capacity < 48 ||
    header + 234 > miner.memory.buffer.byteLength || proof + capacity > miner.memory.buffer.byteLength ||
    (header < proof + capacity && proof < header + 234)) {
  throw new Error("invalid WASM work buffers");
}
for (const args of [[0, 0, 0], [1, 33, 1], [capacity, 0, 1]]) {
  if (miner.verify_job_payout(...args) !== 0) throw new Error("malformed payout proof accepted");
}

console.log(JSON.stringify(report, null, 2));
const matches = [report.wallet, report.miner].every(item => item.byte_identical === true);
if (requireMatch && !matches) {
  throw new Error("Release verification requires fresh, byte-identical wallet and miner modules");
}
console.log(matches ? "WASM_OUTPUTS_VERIFY_OK" : "WASM_RUNTIME_OK_BYTE_MATCH_UNVERIFIED");
