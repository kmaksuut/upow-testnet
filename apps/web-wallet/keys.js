// Single-use dedicated worker (U-PoW 1.0.2 · UPOW-TESTNET-2). Only the encrypted keystore leaves WASM.
self.onmessage = async ({ data: pass }) => {
  self.onmessage = null;
  let wasm;
  try {
    const imports = {
      browser: {
        fill_random(ptr, len) {
          const view = new Uint8Array(wasm.memory.buffer, ptr, len);
          for (let n = 0; n < len; n += 65536) {
            crypto.getRandomValues(view.subarray(n, Math.min(n + 65536, len)));
          }
          return 1;
        },
      },
    };
    const response = await fetch("/mine/keys.wasm", { redirect: "error", cache: "no-store" });
    if (typeof WebAssembly.instantiateStreaming === "function") {
      try {
        wasm = (await WebAssembly.instantiateStreaming(response.clone(), imports)).instance.exports;
      } catch {
        wasm = (await WebAssembly.instantiate(await response.arrayBuffer(), imports)).instance.exports;
      }
    } else {
      wasm = (await WebAssembly.instantiate(await response.arrayBuffer(), imports)).instance.exports;
    }
    new Uint8Array(wasm.memory.buffer, wasm.input_ptr(), pass.length).set(pass);
    const size = wasm.generate(pass.length);
    if (!size || size > 32768) throw Error("generate_failed");
    const json = new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, wasm.backup_ptr(), size));
    const backup = JSON.parse(json);
    if (
      backup.magic !== "UPOW-WALLET-v1" ||
      backup.network !== "ut2" ||
      !backup.address?.startsWith("ut21") ||
      !backup.ciphertext_hex
    ) {
      throw Error("invalid_backup");
    }
    self.postMessage({ json });
  } catch {
    self.postMessage({ error: true });
  } finally {
    pass.fill(0);
    if (wasm) new Uint8Array(wasm.memory.buffer).fill(0);
    self.close();
  }
};
