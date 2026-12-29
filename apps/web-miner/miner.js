"use strict";
const el = (id) => document.getElementById(id);
let worker = null;

function controls(active) {
  for (const id of ["start", "address", "agree", "duty"]) {
    const n = el(id);
    if (n) n.disabled = active;
  }
  const stopBtn = el("stop");
  if (stopBtn) stopBtn.disabled = !active;
}

function stop(reason) {
  worker?.terminate();
  worker = null;
  controls(false);
  const agree = el("agree");
  if (agree) agree.checked = false;
  if (el("status")) el("status").textContent = reason;
}

el("start").onclick = () => {
  if (worker || document.hidden) return;
  if (typeof WebAssembly !== "object" || typeof Worker !== "function") {
    el("status").textContent = "This browser does not support WebAssembly Workers.";
    return;
  }
  const address = el("address").value.trim();
  if (address.startsWith("utn1")) {
    el("status").textContent = "Retired UPOW-TESTNET-1 (utn1) address. Create a new ut21 address.";
    return;
  }
  if (!/^ut21[a-z0-9]{85}$/.test(address)) {
    el("status").textContent = "Enter a valid 89-character public UPOW-TESTNET-2 (ut21...) address.";
    return;
  }
  if (!el("agree").checked) {
    el("status").textContent = "Review the device notice and confirm permission first.";
    return;
  }
  controls(true);
  for (const id of ["attempts", "wins", "rate"]) {
    if (el(id)) el(id).textContent = "0";
  }
  if (el("height")) el("height").textContent = "—";
  el("status").textContent = "Loading the Argon2d WebAssembly engine…";
  try {
    const active = (worker = new Worker("/mine/worker.js"));
    active.onerror = () => {
      if (worker === active) stop("Worker unavailable. Check browser support and available memory (128 MiB required).");
    };
    active.onmessage = ({ data }) => {
      if (worker !== active) return;
      if (data.error) return stop(data.error);
      for (const id of ["height", "attempts", "rate", "wins", "receipt", "status"]) {
        if (data[id] !== undefined && el(id)) el(id).textContent = data[id];
      }
    };
    active.postMessage({ address, duty: Number(el("duty").value) });
  } catch {
    stop("Cannot start a Web Worker in this browser.");
  }
};

el("stop").onclick = () => stop("Stopped · Worker released.");
function leave() {
  if (worker) stop("Stopped · Tab no longer active.");
}
document.addEventListener("visibilitychange", () => {
  if (document.hidden) leave();
});
window.addEventListener("pagehide", leave);
