// Deterministic compatibility checks. No live provider, wallet or block submission.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
const read = path => readFileSync(new URL("../" + path, import.meta.url));
const fixture = JSON.parse(read("vectors/appendix_a_pow_vector.json"));
const negative = JSON.parse(read("vectors/negative_pow_and_tx_vectors.json")).synthetic_pow_nonce9;
const mod = new WebAssembly.Module(read("apps/web-miner/target/wasm32-unknown-unknown/release/upow_web_miner.wasm"));
assert.deepEqual(WebAssembly.Module.imports(mod), []);
const wasm = new WebAssembly.Instance(mod).exports;
function load(hex) {
  const bytes = Buffer.from(hex, "hex");
  assert.equal(bytes.length, 234);
  new Uint8Array(wasm.memory.buffer, wasm.header_ptr(), 234).set(bytes);
  return bytes.readBigUInt64LE(226);
}
assert.equal(wasm.attempt(load(fixture.header)), Number(fixture.target_accept));
assert.equal(wasm.attempt(load(negative.header)), Number(negative.expected_full_accept));
assert.equal(wasm.attempt(5n), 1);
const allocated = wasm.memory.buffer.byteLength;
assert.ok(allocated >= 128*1024*1024);
assert.equal(wasm.attempt(9n), 0);
assert.equal(wasm.memory.buffer.byteLength, allocated);
load("0100" + "00".repeat(32) + fixture.header.slice(68));
assert.equal(wasm.attempt(5n), -1);
console.log("WebAssembly PoW acceptance, rejection, chain binding and memory reuse passed.");
