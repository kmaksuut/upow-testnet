// Test-only Node verification for apps/web-wallet/keys.wasm (O09).
// Uses node:crypto.randomFillSync strictly as a test-only entropy adapter for `browser.fill_random`.
// Never add an insecure fallback in production code.
import assert from "node:assert/strict";
import { randomFillSync } from "node:crypto";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const wasmPath = process.env.UPOW_KEYS_WASM_PATH || join(here, "keys.wasm");
const wasmBytes = await readFile(wasmPath);

let exportsObj;
const imports = {
  browser: {
    fill_random(ptr, len) {
      const view = new Uint8Array(exportsObj.memory.buffer, ptr, len);
      randomFillSync(view);
      return 1;
    },
  },
};

const { instance } = await WebAssembly.instantiate(wasmBytes, imports);
exportsObj = instance.exports;

// Verify required exports exist
for (const name of ["memory", "input_ptr", "addr_ptr", "backup_ptr", "validate_address_ut21", "generate"]) {
  assert.equal(typeof exportsObj[name], name === "memory" ? "object" : "function", `missing export: ${name}`);
}

// 1. Short passphrase (<16 bytes) rejected
const shortPass = new TextEncoder().encode("short-pass");
new Uint8Array(exportsObj.memory.buffer, exportsObj.input_ptr(), shortPass.length).set(shortPass);
assert.equal(exportsObj.generate(shortPass.length), 0, "short passphrase must fail");

// 2. Valid 24-byte passphrase generates valid UPOW-WALLET-v1 / ut21 backup
const pass = new TextEncoder().encode("test-only-passphrase-2026!!");
new Uint8Array(exportsObj.memory.buffer, exportsObj.input_ptr(), pass.length).set(pass);
const size = exportsObj.generate(pass.length);
assert.ok(size > 0 && size <= 32768, `unexpected backup size: ${size}`);
const jsonText = new TextDecoder().decode(new Uint8Array(exportsObj.memory.buffer, exportsObj.backup_ptr(), size));
const backup = JSON.parse(jsonText);
assert.equal(backup.magic, "UPOW-WALLET-v1");
assert.equal(backup.network, "ut2");
assert.ok(backup.address.startsWith("ut21") && backup.address.length === 89);
assert.ok(typeof backup.ciphertext_hex === "string" && backup.ciphertext_hex.length > 0);

// 3. Address validator accepts the generated ut21 address, rejects retired utn1 and corrupt checksum
const addrBytes = new TextEncoder().encode(backup.address);
new Uint8Array(exportsObj.memory.buffer, exportsObj.addr_ptr(), addrBytes.length).set(addrBytes);
assert.equal(exportsObj.validate_address_ut21(addrBytes.length), 1);

const retired = new TextEncoder().encode("utn1" + backup.address.slice(4));
new Uint8Array(exportsObj.memory.buffer, exportsObj.addr_ptr(), retired.length).set(retired);
assert.equal(exportsObj.validate_address_ut21(retired.length), -2);

const bad = new TextEncoder().encode(backup.address.slice(0, -1) + (backup.address.endsWith("q") ? "p" : "q"));
new Uint8Array(exportsObj.memory.buffer, exportsObj.addr_ptr(), bad.length).set(bad);
assert.equal(exportsObj.validate_address_ut21(bad.length), -3);

// 4. Verify failing entropy adapter fails closed
let failExports;
const failInst = await WebAssembly.instantiate(wasmBytes, {
  browser: { fill_random: () => 0 },
});
failExports = failInst.instance.exports;
new Uint8Array(failExports.memory.buffer, failExports.input_ptr(), pass.length).set(pass);
assert.equal(failExports.generate(pass.length), 0, "failed entropy source must fail closed");

console.log("WEB_WALLET_WASM_TESTS_OK (4/4 passed)");
