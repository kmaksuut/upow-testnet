"use strict";
const chain = "39198361bc1c67fd855770c79238f4b867bc7096378643bf82ac2935b55f21fe";
const genesis = "c583246085505788168a2c1bfcefb6ae4ec595dc870597887d28c07f38fb7ae1c813360249407898a6004e68883d33da";
const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
async function request(route, body) {
  const response = await fetch("/mine/" + route, {
    method: "POST", headers: {"Content-Type": "application/json"}, body: JSON.stringify(body),
    signal: AbortSignal.timeout(15000), redirect: "error", cache: "no-store"
  });
  if (response.status === 409) return null;
  if (!response.ok) throw Error(({400:"Invalid address or candidate.",403:"Access requires a signed-in private network device.",429:"Provider busy. Try again later."})[response.status] || "Work provider unavailable. Check node synchronization.");
  return response.json();
}
function check(job, address) {
  const h = job.header_hex;
  if (job.chain_id_hex !== chain || job.genesis_id_hex !== genesis || job.payout_address !== address ||
      !/^[a-f0-9]{468}$/.test(h) || h.slice(4,68) !== chain || h.slice(100,196) !== job.parent_id_hex ||
      h.slice(388,452) !== job.expected_target_hex || !Number.isSafeInteger(job.height) ||
      !Number.isSafeInteger(job.nonce_count) || job.nonce_count < 1 || job.nonce_count > 64 ||
      !/^[0-9]{1,20}$/.test(job.nonce_start) || BigInt(job.nonce_start)+BigInt(job.nonce_count)>2n**64n ||
      !Number.isSafeInteger(job.expires_at_unix) || job.expires_at_unix * 1000 <= Date.now() ||
      job.expires_at_unix * 1000 > Date.now()+65000) throw Error("Invalid or expired work. Verify your clock and provider.");
  const bytes = Uint8Array.from(h.match(/../g), x => parseInt(x,16));
  if (new DataView(bytes.buffer).getBigUint64(34,true) !== BigInt(job.height)) throw Error("Inconsistent height.");
  return bytes;
}
async function mine({address,duty}) {
  if (![25,50,75].includes(duty)) throw Error("Invalid duty.");
  const result = await WebAssembly.instantiateStreaming(fetch("/mine/miner.wasm"), {});
  const wasm = result.instance.exports;
  const start = performance.now();
  let attempts = 0, wins = 0;
  while (true) {
    const job = await request("lease",{payout_address:address});
    if (!job) { await wait(1000); continue; }
    const bytes = check(job,address);
    new Uint8Array(wasm.memory.buffer,wasm.header_ptr(),234).set(bytes);
    postMessage({height:job.height,status:"Mining · " + duty + "% duty · One worker"});
    for (let i=0; i<job.nonce_count && Date.now()<job.expires_at_unix*1000; i++) {
      const nonce = BigInt(job.nonce_start) + BigInt(i);
      const before = performance.now();
      const found = wasm.attempt(nonce);
      const elapsed = performance.now()-before;
      if (found < 0) throw Error("Proof engine rejected the header or could not allocate memory.");
      attempts++;
      postMessage({attempts,rate:(attempts*1000/(performance.now()-start)).toFixed(2)});
      if (found === 1 && Date.now()<job.expires_at_unix*1000) {
        const reply = await request("submit",{job_id:job.job_id,nonce:String(nonce)});
        if (reply?.status === "committed") wins++;
        postMessage({wins,receipt:"Block #" + job.height + " · " + (reply?.status || "expired") + " · Check the explorer for inclusion."});
        await wait(Math.max(500,elapsed*(100/duty-1)));
        break;
      }
      await wait(Math.max(15,elapsed*(100/duty-1)));
    }
  }
}
self.onmessage = ({data}) => {
  self.onmessage = null;
  mine(data).catch(err => postMessage({error:"Stopped · " + err.message}));
};
