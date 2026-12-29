async function readTip() {
  const source = document.querySelector("#source");
  const heightEl = document.querySelector("#height");
  const hrEl = document.querySelector("#network-hashrate");
  try {
    const res = await fetch("/api/dashboard", { signal: AbortSignal.timeout(8000) });
    if (!res.ok) throw Error("http_" + res.status);
    const d = await res.json();
    if (heightEl && d.active?.height != null) {
      heightEl.textContent = Number(d.active.height).toLocaleString("en-US");
    }
    if (source) {
      source.textContent = d.live ? "Live" : "Stored archive";
    }
    if (hrEl) {
      const hr = d.network_hashrate;
      if (hr && hr.hashrate_hps != null && Number.isFinite(Number(hr.hashrate_hps))) {
        hrEl.textContent = Number(hr.hashrate_hps).toFixed(2) + " H/s";
      } else {
        hrEl.textContent = "No recent blocks";
      }
    }
  } catch {
    if (source) source.textContent = "Unavailable";
  }
  setTimeout(readTip, 15000);
}
readTip();

// Illustrative steady-state estimates only. No worker, wallet, or network requests.
const byId = (id) => document.getElementById(id);
const number = (n) => n.toLocaleString("en-US", { maximumSignificantDigits: 4 });

function estimateSolo() {
  const ownEl = byId("personal");
  const totalEl = byId("network");
  if (!ownEl || !totalEl) return;
  const own = ownEl.valueAsNumber;
  const total = totalEl.valueAsNumber;
  const share = own / total;
  if (!(own >= 0 && total > 0 && share <= 1 && Number.isFinite(total))) {
    if (byId("wait")) byId("wait").textContent = "—";
    if (byId("estimate")) byId("estimate").textContent = "Enter a positive network rate at least as large as your rate.";
    return;
  }
  const hours = 120 / 3600 / share;
  if (byId("wait")) {
    byId("wait").textContent = !share
      ? "No work"
      : hours < 1
        ? number(hours * 60) + " min"
        : hours < 24
          ? number(hours) + " h"
          : number(hours / 24) + " days";
  }
  if (byId("estimate")) {
    byId("estimate").textContent =
      number(100 * share) + "% of work · " +
      number(720 * share) + " expected blocks/day · " +
      number(-100 * Math.expm1(-720 * share)) + "% chance of at least one in 24 h (Poisson estimate).";
  }
}
for (const id of ["personal", "network"]) {
  const el = byId(id);
  if (el) el.addEventListener("input", estimateSolo);
}
estimateSolo();

function previewInteger(id, render) {
  const input = document.getElementById(id);
  if (!input) return;
  const update = () => render(input.value && input.validity.valid ? input.valueAsNumber : null);
  input.addEventListener("input", update);
  update();
}

// Authoritative UPOW-TESTNET-2 emission schedule: 6-Year Smooth Annual Step-Down.
// ERA = 262,980 blocks (365.25 days @ 120s), [1000, 700, 500, 350, 240, 160] -> 100 permanent tail.
previewInteger("candidate-height", (height) => {
  const reward = document.getElementById("candidate-reward");
  const gross = document.getElementById("candidate-gross");
  if (!reward || !gross) return;
  if (height === null || height < 0 || !Number.isInteger(height)) {
    reward.textContent = "Invalid height";
    gross.textContent = "Enter a whole number from 0 to 1,000,000,000.";
    return;
  }
  const era = 262980;
  const rates = [1000, 700, 500, 350, 240, 160];
  const rate = height === 0 ? 0 : (rates[Math.floor((height - 1) / era)] ?? 100);
  const issued = rates.reduce(
    (sum, r, i) => sum + BigInt(r) * BigInt(Math.min(era, Math.max(0, height - i * era))),
    BigInt(Math.max(0, height - rates.length * era)) * 100n,
  );
  reward.textContent = rate.toLocaleString("en-US") + " UPOW";
  gross.textContent = issued.toLocaleString("en-US") + " UPOW issued (uncapped)";
});
