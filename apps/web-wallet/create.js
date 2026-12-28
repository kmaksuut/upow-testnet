"use strict";
(() => {
  const get = id => document.getElementById(id);
  const note = message => { get("keyMessage").textContent = message; };
  const quota = "upow.web.created.v1";
  let objectURL, active, address;
  const reset = () => {
    if (objectURL) URL.revokeObjectURL(objectURL);
    objectURL = null;
    get("download").removeAttribute("href");
    get("created").hidden = true;
    get("saved").checked = false;
    get("use").disabled = true;
    get("newAddress").value = "";
    get("publicKey").value = "";
    get("keypass").value = get("repeat").value = "";
    get("create").disabled = false;
    address = null;
  };
  function build(pass) {
    return new Promise((resolve,reject) => {
      const w = new Worker("/mine/keys.js");
      active = w;
      const timer = setTimeout(() => { w.terminate(); reject(Error("Wallet worker timed out.")); },60000);
      const done = json => {
        clearTimeout(timer);
        w.terminate();
        active = null;
        if (json) resolve(json);
        else reject(Error("Key creation failed. Check browser support and available memory."));
      };
      w.onerror = () => done(null);
      w.onmessage = e => done(e.data.json);
      w.postMessage(pass, [pass.buffer]);
    });
  }
  get("create").onclick = async () => {
    if (!window.isSecureContext || !navigator.locks || !window.crypto?.getRandomValues) {
      return note("Use a secure browser with Web Locks and secure randomness.");
    }
    if (!get("stop").disabled) return note("Stop mining before creating a wallet.");
    const text = get("keypass").value;
    if (text !== get("repeat").value) return note("Passphrases do not match.");
    const pass = new TextEncoder().encode(text);
    if (text.trim().length < 16 || pass.length > 256 || text.trim() !== text) {
      pass.fill(0);
      return note("Use at least 16 characters, at most 256 UTF-8 bytes and no outer spaces.");
    }
    get("keypass").value = get("repeat").value = "";
    get("create").disabled = true;
    note("Creating and checking your encrypted backup on this device…");
    try {
      await navigator.locks.request(quota, async () => {
        const times = JSON.parse(localStorage.getItem(quota) || "[]")
          .filter(t => Number.isSafeInteger(t) && t > Date.now()-86400000);
        if (times.length >= 3) throw Error("Browser limit reached. Try again after " +
          new Date(Math.min(...times)+86400000).toLocaleString("en-US") + ".");
        localStorage.setItem(quota, JSON.stringify(times));
        const json = await build(pass);
        const backup = JSON.parse(json);
        localStorage.setItem(quota, JSON.stringify([...times,Date.now()]));
        address = backup.address;
        get("newAddress").value = address;
        get("publicKey").value = backup.pk_hex;
        objectURL = URL.createObjectURL(new Blob([json],{type:"application/json"}));
        const download = get("download");
        download.href = objectURL;
        download.download = "upow-testnet-" + address.slice(-12) + ".wallet.json";
        get("created").hidden = false;
        get("saved").disabled = true;
        note("Encrypted backup verified locally. Save it before leaving this page.");
      });
    } catch (e) {
      get("create").disabled = false;
      note(e.name === "Error" ? e.message : "Browser storage or worker unavailable. No address has been selected.");
    } finally {
      if (pass.byteLength) pass.fill(0);
    }
  };
  get("download").onclick = () => { get("saved").disabled = false; };
  get("saved").onchange = () => { get("use").disabled = !get("saved").checked; };
  get("use").onclick = () => {
    if (!address || !get("saved").checked || !get("stop").disabled) return;
    get("address").value = address;
    reset();
    get("keyPanel").open = false;
    note("Create a new keypair here or paste an existing public address below.");
    get("status").textContent = "Reward address selected. Review it before starting.";
  };
  get("discard").onclick = () => {
    if (confirm("Discard this in-memory backup? Without your saved file and passphrase access will be lost.")) {
      reset();
      note("Cleared from this page.");
    }
  };
  addEventListener("beforeunload",e => {
    if (objectURL && !get("saved").checked) { e.preventDefault(); e.returnValue = true; }
  });
  addEventListener("pagehide",() => { active?.terminate(); reset(); });
})();
