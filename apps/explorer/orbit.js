async function readTip(){
  const source=document.querySelector("#source");
  try {
    const res=await fetch("/api/dashboard",{signal:AbortSignal.timeout(8000)});
    if(!res.ok) throw Error();
    const d=await res.json();
    document.querySelector("#height").textContent="#"+d.active.height.toLocaleString("en-US");
    source.textContent=d.live?"Node online":"Stored archive";
  } catch {source.textContent="Unavailable";}
  setTimeout(readTip,15000);
}
readTip();

// Illustrative steady-state estimates only. No worker, wallet or network requests.
const byId = id => document.getElementById(id);
const number = n => n.toLocaleString("en-US", {maximumSignificantDigits: 4});
function estimateSolo() {
  const own = byId("personal").valueAsNumber;
  const total = byId("network").valueAsNumber;
  const share = own / total;
  if (!(own >= 0 && total > 0 && share <= 1 && Number.isFinite(total))) {
    byId("wait").textContent = "—";
    byId("estimate").textContent = "Enter a positive network rate at least as large as your rate.";
    return;
  }
  const hours = 120 / 3600 / share;
  byId("wait").textContent = !share ? "No work" : hours < 1 ? number(hours * 60) + " min" :
    hours < 24 ? number(hours) + " h" : number(hours / 24) + " days";
  byId("estimate").textContent = number(100 * share) + "% of work · " +
    number(720 * share) + " expected blocks/day · " +
    number(-100 * Math.expm1(-720 * share)) + "% chance of at least one in 24 h (Poisson estimate).";
}
function showEra() {
  const index = byId("era").valueAsNumber - 1;
  const units = Math.floor(1e9 / (2 ** index));
  byId("period").textContent = units ? String(index + 1) : "After issuance";
  byId("subsidy").textContent = units ? (units / 1e8).toFixed(8) + " UPOW" : "Fees only";
  byId("range").textContent = "#" + (index * 1050000 + 1).toLocaleString("en-US") +
    (units ? " – #" + ((index + 1) * 1050000).toLocaleString("en-US") : " onward");
}
for (const id of ["personal", "network"]) byId(id).addEventListener("input", estimateSolo);
byId("era").addEventListener("input", showEra);
estimateSolo();
showEra();

function previewInteger(id, render) {
  const input = document.getElementById(id);
  if (!input) return;
  const update = () => render(input.value && input.validity.valid ? input.valueAsNumber : null);
  input.addEventListener("input", update);
  update();
}
previewInteger("candidate-height", height => {
  const reward = document.getElementById("candidate-reward");
  const gross = document.getElementById("candidate-gross");
  if (height === null) {
    reward.textContent = "Invalid height";
    gross.textContent = "Enter a whole number from 0 to 1,000,000,000.";
    return;
  }
  const era = 525960;
  const rates = [1000, 500, 250, 125];
  const rate = height === 0 ? 0 : rates[Math.floor((height-1)/era)] ?? 100;
  const issued = rates.reduce((sum,r,i) => sum + r*Math.min(era, Math.max(0,height-i*era)), Math.max(0,height-4*era)*100);
  reward.textContent = rate.toLocaleString("en-US")+" UPOW";
  gross.textContent = issued.toLocaleString("en-US")+" UPOW issued";
});
previewInteger("demo-route", n => {
  document.getElementById("demo-split").textContent = n === null ? "Enter 1 to 600,000 uni" :
    [Math.min(n,300000),Math.max(0,n-300000)].map(x=>x.toLocaleString("en-US")).join(" + ");
});
