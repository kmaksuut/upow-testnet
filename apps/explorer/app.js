const byId = (id) => document.getElementById(id);
const fmt = new Intl.NumberFormat("en-US", { maximumFractionDigits: 3 });
const date = (seconds) => new Date(seconds * 1000).toLocaleString("en-US");
const compact = (id) => id?.length > 24 ? id.slice(0, 13) + "…" + id.slice(-8) : id ?? "—";
let revision = 0;
let oldestBlock = null;
let showingArchivePage = false;
let addressRevision = 0;
let detailRevision = 0;
let addressBusy = false;
let detailBusy = false;
let selectedDetail = null;
let streamLive = false;
let websocketLive = false;
let websocketSources;
let refreshing = false;
let refreshPending = false;
let chainRefreshPending = false;
const addressPage = location.pathname === "/addresses";
const mempoolPage = location.pathname === "/mempool";
const dashboardPage = !addressPage && !mempoolPage;
const sourceLabel = (source) => source === "desktop" ? "Desktop node" : "Testnet archive node";
let mempoolOffset = 0;
let mempoolRevision = 0;
const extraQuery = new URLSearchParams(location.search);
if (extraQuery.get("view") === "desktop") byId("view").value = "desktop";
const initialOffset = Number(extraQuery.get("offset"));
let addressOffset = Number.isSafeInteger(initialOffset) && initialOffset >= 0 ? initialOffset : 0;
if (extraQuery.get("balance") === "zero") byId("balance").value = "zero";

function updateNav() {
  for (const link of document.querySelectorAll("header nav a")) {
    if (link.pathname.endsWith(".pdf")) continue;
    let url;
    try {
      url = new URL(link.href, location.origin);
    } catch {
      continue;
    }
    // Never rewrite external links (e.g. GitHub repository or docs URLs)!
    if (url.origin !== location.origin) continue;
    if (url.pathname.startsWith("/mine") || url.pathname.startsWith("/guide")) continue;
    url.searchParams.set("view", byId("view").value);
    link.href = url.pathname + url.search;
    if (url.pathname === location.pathname) link.setAttribute("aria-current", "page");
  }
}

function element(tag, value, cls) {
  const node = document.createElement(tag);
  if (value != null) node.textContent = String(value);
  if (cls) node.className = cls;
  return node;
}
function money(atomic) {
  if (atomic == null) return "—";
  const n = BigInt(atomic);
  const positive = n < 0n ? -n : n;
  const fraction = (positive % 100000000n).toString().padStart(8, "0").replace(/0+$/, "");
  return (n < 0n ? "−" : "") + (positive / 100000000n).toLocaleString("en-US") +
    (fraction ? "." + fraction : "") + " UPOW";
}
function action(text, query) {
  const button = element("button", text, "link");
  button.title = String(query);
  button.type = "button";
  button.addEventListener("click", () => search(query));
  return button;
}
function table(headings, rows) {
  const result = element("table");
  const head = result.createTHead().insertRow();
  for (const name of headings) head.append(element("th", name));
  const body = result.createTBody();
  for (const row of rows) {
    const tr = body.insertRow();
    for (const value of row) {
      const cell = tr.insertCell();
      cell.append(value instanceof Node ? value : document.createTextNode(value ?? "—"));
    }
  }
  return result;
}
function blockRows(blocks) {
  return blocks.map((b) => [action(fmt.format(b.height), b.height), action(compact(b.block_id), b.block_id),
    date(b.time), b.miner ? action(compact(b.miner.address), b.miner.address) : "—",
    b.tx_count == null ? "Pruned" : String(b.tx_count)]);
}
function addressCell(addresses, fallback) {
  if (!addresses.length) return fallback;
  const cell = element("div", null, "address-cell");
  for (const address of addresses.slice(0, 2)) cell.append(action(compact(address), address));
  if (addresses.length > 2) cell.append(element("small", "+" + (addresses.length - 2) + " address"));
  return cell;
}
function receiverAddresses(tx) {
  return [...new Set(tx.outputs.filter((output) => output.kind !== "input_address").map((output) => output.address))];
}
function txRows(txs) {
  return txs.map((t) => [action(compact(t.txid), t.txid),
    addressCell(t.senders.map((sender) => sender.address), t.kind === "reward" ? "Block reward" : "—"),
    addressCell(receiverAddresses(t), "—"), money(t.transferred_atomic ?? (t.kind === "reward" ? t.miner?.reward_atomic : null)),
    action(t.height, t.height)]);
}
async function read(path, params = {}) {
  const query = new URLSearchParams({ view: byId("view").value, ...params });
  const result = await fetch("/api/" + path + "?" + query);
  const data = await result.json();
  if (!result.ok) throw new Error(data.error);
  return data;
}
function metric(title, value, note) {
  const card = element("div", null, "metric");
  card.append(element("small", title), element("strong", value), element("small", note));
  return card;
}
function mib(bytes) {
  return bytes == null ? "—" : fmt.format(bytes / 1048576) + " MiB";
}
function renderSupply(supply) {
  byId("supply-metrics").replaceChildren(
    metric("Total issued", money(supply?.minted_atomic), "Gross canonical subsidies"),
    metric("Circulating supply", money(supply?.circulating_atomic), "Total issued minus explicit burns"),
    metric("Burned", money(supply?.burned_atomic), "Cumulative protocol burns"),
    metric("Maximum supply", "Uncapped", "Ongoing 100 UPOW tail subsidy"),
  );
}
function applySources(sources) {
  const select = byId("view");
  select.parentElement.hidden = sources.length <= 1;
  if (!sources.includes(select.value) && sources.length) {
    select.value = sources[0];
    select.dispatchEvent(new Event("change"));
  }
}
async function dashboard() {
  const change = revision;
  try {
    const d = await read("dashboard");
    if (change !== revision) return;
    if (Array.isArray(d.sources)) applySources(d.sources);
    byId("network").textContent = "Testnet";
    let status = "";
    if (!d.live) status = "Showing stored archive data.";
    else if (d.other_active && !d.same_tip) {
      status = "Chain tips differ. Current view " + d.active.height + ", other node " + d.other_active.height + ". ";
    }
    if (d.candidate && d.candidate.height > d.active.height) {
      status += "Candidate header " + d.candidate.height + ".";
    }
    byId("status").textContent = status;
    const hr = d.network_hashrate;
    const hrText = hr && hr.hashrate_hps != null ? fmt.format(Number(hr.hashrate_hps)) + " H/s" : (hr?.state === "estimating" ? "Estimating" : "No recent blocks");
    const hrSub = hr && hr.sample_count != null ? "2h rolling observation · " + hr.sample_count + " blocks" : "2h rolling wall-clock window";
    const chainSz = d.storage?.canonical_chain_bytes != null ? mib(d.storage.canonical_chain_bytes) : "Unavailable";
    const archSz = d.storage?.archive_storage_bytes != null ? mib(d.storage.archive_storage_bytes) : mib(d.storage?.db_file_bytes);
    byId("metrics").replaceChildren(
      metric("Block height", fmt.format(d.active.height), compact(d.active.block_id)),
      metric("Estimated network rate", hrText, hrSub),
      metric("Observed block interval", d.average_block_seconds == null ? "—" : fmt.format(d.average_block_seconds) + " s",
        "Target " + d.target_block_seconds + "s · " + d.sample_blocks + " block window"),
      metric("Active nodes", d.active_nodes_count ?? d.peers ?? "Unknown", "Directly connected to this node"),
      metric("Mempool", d.mempool ?? "—", "Pending on selected node"),
      metric("Chain size", chainSz, "Archive storage " + archSz),
    );
    if (dashboardPage) {
      const recent = d.blocks.slice().reverse();
      const cap = 8 * 1024 * 1024;
      const peak = Math.max(1, ...recent.map(b => b.bytes || 0));
      byId("pulse").hidden = !recent.length;
      byId("bars").replaceChildren(...recent.map(b => {
        const btn = action(String(b.height), String(b.height));
        const bar = element("meter");
        bar.max = peak;
        bar.value = b.bytes ?? 0;
        const pct = b.bytes == null ? "missing" : ((b.bytes / cap) * 100).toFixed(2) + "% of 8 MiB";
        btn.title = "Block height " + b.height + " · " + (b.bytes == null ? "Body unavailable" : fmt.format(b.bytes) + " B (" + pct + ")");
        btn.setAttribute("aria-label", btn.title);
        btn.prepend(bar);
        return btn;
      }));
      byId("range").textContent = recent.length ? "Block height " + recent[0].height + " → " + recent.at(-1).height + "   ·   Largest block " + fmt.format(peak) + " B" : "";
    }
    if (!websocketLive) renderSupply(d.supply);
    if (!showingArchivePage) {
      byId("blocks").replaceChildren(table(["Height", "Block", "Time", "Miner", "Transaction"], blockRows(d.blocks)));
      oldestBlock = d.blocks.at(-1)?.height ?? 0;
      byId("more").hidden = oldestBlock <= 0;
    }
    byId("transactions").replaceChildren(d.transactions.length
      ? table(["TxID", "Sender", "Recipient", "Amount", "Block"], txRows(d.transactions))
      : element("p", "No regular transfers on this branch yet."));
    byId("updated").textContent = "Updated · " + date(d.updated);
    byId("identifiers").textContent = d.chain_id ? "ChainID " + d.chain_id + " · Genesis " + compact(d.genesis_id) : "Local archive";
  } catch (error) {
    if (change === revision) byId("status").textContent = error.message;
  }
}
async function loadMempool(offset = mempoolOffset) {
  mempoolOffset = offset;
  const change = ++mempoolRevision;
  const list = byId("mempool-list");
  const previous = byId("mempool-previous");
  const next = byId("mempool-next");
  try {
    const result = await read("mempool", {offset});
    if (change !== mempoolRevision) return;
    previous.hidden = result.previous_offset == null;
    next.hidden = result.next_offset == null;
    previous.onclick = () => loadMempool(result.previous_offset);
    next.onclick = () => loadMempool(result.next_offset);
    if (!result.available) {
      list.replaceChildren(element("p", "Mempool data unavailable for this node."));
      return;
    }
    const description = sourceLabel(result.source) + " · " + fmt.format(result.tx_count) + " pending transactions";
    list.replaceChildren(element("p", description, "rank-summary"));
    if (result.rows.length) {
      list.append(table(["TxID", "First seen by node", "Confirmations"], result.rows.map((tx) => [
        action(compact(tx.txid), tx.txid), date(tx.seen_unix_ms / 1000), "0 · Awaiting block",
      ])));
    } else if (result.tx_count === 0) {
      list.append(element("p", "No pending transactions on this node."));
    }
    if (!result.complete) list.append(element("p", "Node event history lacks some pending transaction IDs."));
  } catch (error) {
    if (change !== mempoolRevision) return;
    previous.hidden = next.hidden = true;
    list.replaceChildren(element("p", error.message, "error"));
  }
}
async function loadAddresses(offset = addressOffset, quiet = false) {
  if (quiet && addressBusy) return;
  const change = ++addressRevision;
  const panel = byId("address-list");
  const balance = byId("balance").value;
  addressBusy = true;
  addressOffset = offset;
  if (!quiet) panel.replaceChildren(element("p", "Loading addresses…"));
  try {
    const result = await read("addresses", {offset, balance});
    if (change !== addressRevision) return;
    if (offset > 0 && !result.rows.length) {
      return loadAddresses(Math.max(0, Math.floor((result.matched_addresses - 1) / 50) * 50));
    }
    const url = new URL(location.href);
    url.searchParams.set("offset", offset);
    url.searchParams.set("view", byId("view").value);
    if (balance === "zero") url.searchParams.set("balance", "zero");
    else url.searchParams.delete("balance");
    history.replaceState(null, "", url);
    panel.replaceChildren(
      element("p", fmt.format(result.total_addresses) + " addresses · " +
        fmt.format(result.zero_balance_addresses) + " zero balance · Block height " + fmt.format(result.height), "rank-summary"),
      result.rows.length ? table(["Rank", "Address", "Total balance", "Spendable", "UTXO", "Transaction"], result.rows.map((row) => [
        fmt.format(row.rank), action(compact(row.address), row.address), money(row.total_atomic),
        money(row.spendable_atomic), row.utxos, row.history_count,
      ])) : element("p", balance === "zero" ? "No zero-balance addresses on the active chain." : "No known addresses on this chain.")
    );
    if (!result.history_complete) {
      panel.append(element("p", "Older block bodies are missing. Address history may be incomplete.", "rank-summary"));
    }
    const controls = element("div", null, "pagination");
    for (const [label, page] of [["Previous page", result.previous_offset], ["Next page", result.next_offset]]) {
      if (page == null) continue;
      const button = element("button", label, "quiet");
      button.addEventListener("click", () => loadAddresses(page));
      controls.append(button);
    }
    panel.append(controls);
  } catch (error) {
    if (change === addressRevision && !quiet) panel.replaceChildren(element("p", error.message, "error"));
  } finally {
    if (change === addressRevision) addressBusy = false;
  }
}
function pairs(labels) {
  const list = element("dl", null, "data");
  for (const [label, value] of labels) list.append(element("dt", label), element("dd", value ?? "—"));
  return list;
}
async function search(q, offset = 0, quiet = false) {
  if (quiet && detailBusy) return;
  const change = ++detailRevision;
  detailBusy = true;
  selectedDetail = {q, offset};
  const panel = byId("detail");
  panel.hidden = false;
  if (!quiet) {
    const link = new URL(location.href);
    link.searchParams.set("q", q);
    history.replaceState(null, "", link);
    panel.replaceChildren(element("p", "Searching…"));
  }
  try {
    const d = await read("search", {q, offset});
    if (change !== detailRevision) return;
    if (d.type === "block") {
      panel.replaceChildren(element("h2", "Block height " + fmt.format(d.height)), pairs([
        ["Block ID", d.block_id], ["Parent block", d.parent_id], ["Time", date(d.time)],
        ["Cumulative work", d.work], ["PoW target", d.target], ["Body", d.bytes == null ? "Pruned" : d.bytes + " B"],
        ["Transaction count", d.tx_count], ["Block reward", money(d.miner?.reward_atomic)],
      ]), element("h2", "Block producer"),
      d.miner ? addressCell([d.miner.address], "—") : element("p", "No reward address."),
      table(["Transaction ID", "Sender", "Recipient", "Amount", "Block"], txRows(d.transactions)));
    } else if (d.type === "transaction") {
      const flow = element("div", null, "transaction-flow");
      const senders = element("section");
      senders.append(element("h2", "Sender"), addressCell(d.senders.map(s => s.address), d.kind === "reward" ? "Block reward" : "Input records unavailable."));
      const recipients = element("section");
      recipients.append(element("h2", "Recipient"), addressCell(receiverAddresses(d), "Returned to input addresses"));
      flow.append(senders, recipients);
      panel.replaceChildren(element("h2", d.kind === "reward" ? "Block reward" : "Transfer"), flow, pairs([
        ["TxID", d.txid], ["First confirmation height", String(d.height)], ["Confirmation depth", d.confirmations + " block"], ["Block ID", d.block_id],
        ["Version", d.version], ["Size", d.frame_bytes + " B · body " + d.body_bytes + " B"],
        ["Inputs / outputs", d.inputs.length + " / " + d.outputs.length], ["Total output", money(d.output_atomic)],
        ["To non-input addresses", money(d.transferred_atomic)], ["Transaction fee", money(d.fee_atomic)],
        ["Fee rate", fmt.format(Number(d.fee_atomic) / d.frame_bytes) + " uni/B"], ["Burn", money(d.burn_atomic)],
      ]), element("h2", "Block producer"),
      addressCell(d.miner ? [d.miner.address] : [], "Reward address unavailable"),
      table(["Output address", "Type", "Amount"], d.outputs.map(o => [action(compact(o.address), o.address),
        { input_address: "Change to input address", reward: "Block reward", recipient: "Recipient", unclassified: "Output" }[o.kind], money(o.atomic)])));
      if (d.inputs.length) panel.append(table(["Spent output", "Address", "Vout", "Amount"],
        d.inputs.map(i => [action(compact(i.txid), i.txid), i.address ? action(compact(i.address), i.address) : "—", i.vout, money(i.atomic)])));
    } else if (d.type === "pending_transaction") {
      selectedDetail.pending = true;
      panel.replaceChildren(element("h2", "Transaction awaiting confirmation"), pairs([
        ["TxID", d.txid], ["Observed by", sourceLabel(d.source)],
        ["First seen by node", date(d.seen_unix_ms / 1000)], ["Confirmations", "0 · Awaiting block"],
      ]));
    } else {
      panel.replaceChildren(element("h2", "Address"), pairs([
        ["Address", d.address], ["Total", money(d.total_atomic)], ["Spendable", money(d.spendable_atomic)],
        ["Immature", money(d.immature_atomic)], ["UTXO", d.utxos], ["Transaction record", d.history_count],
      ]), table(["Transaction", "Block", "Net change"], d.activity.map(a =>
        [action(compact(a.txid), a.txid), action(a.height, a.height), money(a.net_atomic)])));
      if (!d.seen_on_chain) panel.append(element("p", "No record for this address on the selected chain."));
    }
    if (d.next_offset != null) {
      const next = element("button", "More records", "quiet");
      next.addEventListener("click", () => search(q, d.next_offset));
      panel.append(next);
    }
    if (!quiet) panel.scrollIntoView({block: "nearest"});
  } catch (error) {
    if (change === detailRevision) panel.replaceChildren(element("p", error.message, "error"));
  } finally {
    if (change === detailRevision) detailBusy = false;
  }
}

async function refreshLive(chainChanged = false) {
  refreshPending = true;
  chainRefreshPending ||= chainChanged;
  if (refreshing) return;
  refreshing = true;
  try {
    while (refreshPending) {
      refreshPending = false;
      const updateChain = chainRefreshPending;
      chainRefreshPending = false;
      const tasks = [];
      if (dashboardPage) tasks.push(dashboard());
      if (mempoolPage) tasks.push(loadMempool());
      if (updateChain && addressPage) tasks.push(loadAddresses(addressOffset, true));
      if (selectedDetail && (updateChain || selectedDetail.pending)) {
        tasks.push(search(selectedDetail.q, selectedDetail.offset, true));
      }
      await Promise.all(tasks);
    }
  } finally {
    refreshing = false;
  }
}

function streamStatus(connected, connection = "") {
  streamLive = connected;
  const status = byId("stream-status");
  status.dataset.live = String(connected);
  status.textContent = connected ? "● Live" : "Reconnecting";
  status.title = connected ? "Live stream connected (" + connection + ")" : "Polling fallback active";
}

function connectLive() {
  streamStatus(false);
  setInterval(() => { if (!streamLive) refreshLive(true); }, 5000);
  let fallback;
  let lastTip;
  function updateChain(sources, connection) {
    applySources(Object.keys(sources));
    const current = sources[byId("view").value];
    const tip = current?.id ?? null;
    if (dashboardPage) renderSupply(current?.supply);
    streamStatus(true, connection);
    refreshLive(lastTip !== tip);
    lastTip = tip;
  }
  function connectFallback() {
    if (fallback || typeof EventSource !== "function") return;
    fallback = new EventSource("/api/events");
    fallback.addEventListener("chain", (event) => updateChain(JSON.parse(event.data), "SSE"));
    fallback.addEventListener("heartbeat", () => refreshLive());
    fallback.addEventListener("error", () => {
      lastTip = undefined;
      streamStatus(false);
    });
  }
  function connectSocket() {
    if (typeof WebSocket !== "function") return connectFallback();
    const url = new URL("/api/live", location.href);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    const socket = new WebSocket(url);
    const timeout = setTimeout(() => socket.close(), 8000);
    socket.addEventListener("message", (event) => {
      clearTimeout(timeout);
      const update = JSON.parse(event.data);
      if (update.type === "chain") {
        fallback?.close();
        fallback = undefined;
        websocketLive = true;
        websocketSources = update.sources;
        updateChain(update.sources, "WebSocket");
      } else if (update.type === "heartbeat") refreshLive();
    });
    socket.addEventListener("close", () => {
      clearTimeout(timeout);
      if (!fallback) streamStatus(false);
      lastTip = undefined;
      websocketLive = false;
      websocketSources = undefined;
      connectFallback();
      setTimeout(connectSocket, 10000);
    });
  }
  connectSocket();
}
byId("search").addEventListener("submit", (e) => {
  e.preventDefault();
  const q = byId("query").value.trim();
  if (q) search(q);
});
byId("view").addEventListener("change", () => {
  revision++;
  addressRevision++;
  detailRevision++;
  mempoolRevision++;
  addressBusy = detailBusy = false;
  selectedDetail = null;
  oldestBlock = null;
  showingArchivePage = false;
  byId("latest").hidden = true;
  byId("more").hidden = true;
  byId("detail").hidden = true;
  updateNav();
  if (addressPage) loadAddresses(0);
  else if (mempoolPage) loadMempool(0);
  else {
    if (websocketLive) renderSupply(websocketSources?.[byId("view").value]?.supply);
    refreshLive();
  }
});
byId("balance").addEventListener("change", () => loadAddresses(0));
byId("latest").addEventListener("click", () => {
  revision++;
  showingArchivePage = false;
  byId("latest").hidden = true;
  byId("more").hidden = true;
  refreshLive();
});
byId("more").addEventListener("click", async () => {
  const change = revision;
  const button = byId("more");
  button.disabled = true;
  showingArchivePage = true;
  try {
    const blocks = await read("blocks", {before: oldestBlock});
    if (change !== revision) return;
    const body = table([], blockRows(blocks)).tBodies[0];
    byId("blocks").querySelector("tbody").append(...Array.from(body.rows));
    oldestBlock = blocks.at(-1)?.height ?? 0;
    button.hidden = oldestBlock <= 0;
    byId("latest").hidden = false;
  } catch (error) {
    if (change === revision) showingArchivePage = !byId("latest").hidden;
    byId("status").textContent = error.message;
  } finally {
    button.disabled = false;
  }
});
updateNav();
if (!dashboardPage) {
  byId("metrics").hidden = true;
  byId("supply").hidden = true;
  byId("chain-panels").hidden = true;
}
if (addressPage) {
  byId("heading").textContent = "Network addresses";
  byId("addresses").hidden = false;
  loadAddresses();
} else if (mempoolPage) {
  byId("heading").textContent = "Pending transactions";
  byId("mempool").hidden = false;
  loadMempool();
} else refreshLive();
connectLive();

if (extraQuery.get("q")) search(extraQuery.get("q"));
