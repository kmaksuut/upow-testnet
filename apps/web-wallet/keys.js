// Single-use dedicated worker. Only the encrypted standard keystore leaves WASM.
self.onmessage = async ({data: pass}) => {
  self.onmessage = null;
  let wasm;
  try {
    const imports = {browser: {fill_random(ptr, len) {
      const view = new Uint8Array(wasm.memory.buffer, ptr, len);
      for (let n = 0; n < len; n += 65536) crypto.getRandomValues(view.subarray(n,n+65536));
      return 1;
    }}};
    const response = await fetch("/mine/keys.wasm", {redirect:"error",cache:"no-store"});
    wasm = (await WebAssembly.instantiateStreaming(response, imports)).instance.exports;
    new Uint8Array(wasm.memory.buffer, wasm.input_ptr(), pass.length).set(pass);
    const size = wasm.generate(pass.length);
    if (!size || size > 32768) throw Error();
    const json = new TextDecoder().decode(new Uint8Array(wasm.memory.buffer, wasm.backup_ptr(), size));
    const backup = JSON.parse(json);
    if (backup.magic !== "UPOW-WALLET-v1" || backup.network !== "udv" || !backup.ciphertext_hex) throw Error();
    self.postMessage({json});
  } catch {
    self.postMessage({error:true});
  } finally {
    pass.fill(0);
    if (wasm) new Uint8Array(wasm.memory.buffer).fill(0);
    self.close();
  }
};
