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
  if (worker) {
    try {
      worker.postMessage({ type: "stop" });
    } catch {
      // ignore if already terminated
    }
    worker.terminate();
    worker = null;
  }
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
    active.onerror = (ev) => {
      if (worker === active) {
        stop(ev?.message || "Worker unavailable. Check browser support and available memory (128 MiB required).");
      }
    };
    active.onmessage = ({ data }) => {
      if (worker !== active || !data) return;
      if (data.type === "ping") {
        try {
          active.postMessage({ type: "pong", ts: data.ts });
        } catch {
          stop("Stopped · Worker channel closed.");
        }
        return;
      }
      if (data.height !== undefined && el("height")) el("height").textContent = String(data.height);
      if (data.attempts !== undefined && el("attempts")) el("attempts").textContent = String(data.attempts);
      if (data.hps !== undefined && el("rate")) el("rate").textContent = Number(data.hps).toFixed(2);
      if (data.wins !== undefined && el("wins")) el("wins").textContent = String(data.wins);

      switch (data.type) {
        case "job":
          if (el("status")) el("status").textContent = `Mining · Job #${data.height} leased (${data.provider || "default"})`;
          break;
        case "progress":
          if (el("status")) el("status").textContent = `Mining · ${Number(data.hps || 0).toFixed(2)} H/s`;
          break;
        case "status": {
          const msg = data.lastError ? `${data.state}: ${data.lastError}` : `Status: ${data.state}`;
          if (el("status")) el("status").textContent = msg;
          break;
        }
        case "candidate":
          if (el("receipt")) {
            el("receipt").textContent = `Candidate at height ${data.height} (nonce ${data.nonceStr}): ${data.outcome}`;
          }
          break;
        case "fatal":
          stop(data.error || "Worker error.");
          break;
        case "stopped":
          stop("Stopped · Worker released.");
          break;
        default:
          if (data.error) stop(String(data.error));
          else if (data.status && el("status")) el("status").textContent = String(data.status);
          break;
      }
    };
    active.postMessage({ type: "start", address, duty: Number(el("duty").value) });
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
document.addEventListener("freeze", leave);
window.addEventListener("pagehide", leave);
window.addEventListener("beforeunload", leave);
window.addEventListener("unload", leave);
