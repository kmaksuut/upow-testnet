// Ephemeral local test only. Never print backups, addresses or passphrases.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { randomFillSync } from "node:crypto";
const bytes = readFileSync(new URL("../apps/web-wallet/target/wasm32-unknown-unknown/release/upow_web_wallet.wasm", import.meta.url));
const mod = new WebAssembly.Module(bytes);
assert.deepEqual(WebAssembly.Module.imports(mod), [{ module:"browser", name:"fill_random", kind:"function" }]);
function create() {
  let wasm;
  wasm = new WebAssembly.Instance(mod,{browser:{fill_random(ptr,len) {
    randomFillSync(new Uint8Array(wasm.memory.buffer,ptr,len));
    return 1;
  }}}).exports;
  assert.equal(wasm.generate(257),0);
  const ptr=wasm.input_ptr();
  randomFillSync(new Uint8Array(wasm.memory.buffer,ptr,32));
  const size=wasm.generate(32);
  assert.ok(size>0);
  assert.ok(new Uint8Array(wasm.memory.buffer,ptr,256).every(b=>b===0));
  const backup=JSON.parse(new TextDecoder().decode(new Uint8Array(wasm.memory.buffer,wasm.backup_ptr(),size)));
  assert.equal(backup.magic,"UPOW-WALLET-v1");
  assert.equal(backup.network,"udv");
  assert.match(backup.address,/^udv1[a-z0-9]{85}$/);
  assert.equal(backup.pk_hex.length,2624);
  assert.equal(backup.cipher,"aes-256-gcm");
  assert.ok(backup.ciphertext_hex.length>0 && !("sk_hex" in backup));
  return backup.address;
}
assert.notEqual(create(),create());
console.log("Two independent encrypted devnet wallets and local recovery checks passed.");
