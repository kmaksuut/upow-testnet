"use strict";
const el = id => document.getElementById(id);
let worker = null;
function controls(active) {
  for (const id of ["start","address","agree","duty"]) el(id).disabled = active;
  el("stop").disabled = !active;
}
function stop(reason) {
  worker?.terminate();
  worker = null;
  controls(false);
  el("agree").checked = false;
  el("status").textContent = reason;
}
el("start").onclick = () => {
  if (worker || document.hidden) return;
  const address = el("address").value.trim();
  if (!/^utn1[a-z0-9]{85}$/.test(address)) {
    el("status").textContent = "Enter an 89-character public testnet address.";
    return;
  }
  if (!el("agree").checked) {
    el("status").textContent = "Review the device notice and confirm permission first.";
    return;
  }
  controls(true);
  for (const id of ["attempts","wins","rate"]) el(id).textContent = "0";
  el("height").textContent = "—";
  el("status").textContent = "Loading the reference proof-of-work engine…";
  try {
    const active = worker = new Worker("/mine/worker.js");
    active.onerror = () => { if (worker === active) stop("Worker unavailable. Check browser support and memory."); };
    active.onmessage = ({data}) => {
      if (worker !== active) return;
      if (data.error) return stop(data.error);
      for (const id of ["height","attempts","rate","wins","receipt","status"]) {
        if (data[id] !== undefined) el(id).textContent = data[id];
      }
    };
    active.postMessage({address, duty: Number(el("duty").value)});
  } catch { stop("Cannot start a Web Worker in this browser."); }
};
el("stop").onclick = () => stop("Stopped · Worker released.");
function leave() { if (worker) stop("Stopped · Tab no longer active."); }
document.addEventListener("visibilitychange", () => { if (document.hidden) leave(); });
window.addEventListener("pagehide", leave);
