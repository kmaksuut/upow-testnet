import { ADDRESS_PREFIX } from "@upow/network-model";

export type AppSection = "home" | "pools" | "explorer" | "mine" | "guide" | "whitepaper" | "legal" | "notfound";

export type ExplorerTab =
  | "overview"
  | "blocks"
  | "transactions"
  | "addresses"
  | "mempool"
  | "supply"
  | "status"
  | "charts"
  | "detail";

export interface ParsedRoute {
  section: AppSection;
  explorerTab: ExplorerTab;
  entityKind?: "block" | "tx" | "address";
  entityId?: string;
  canonicalPath: string;
}

export function parseRoute(pathname: string, search = ""): ParsedRoute {
  const clean = pathname.replace(/\/+$/, "") || "/";
  if (clean === "/") {
    return { section: "home", explorerTab: "overview", canonicalPath: "/" };
  }
  if (/^\/pools(?:\/[a-z0-9][a-z0-9-]{0,47})?$/.test(clean)) {
    return { section: "pools", explorerTab: "overview", entityId: clean.split("/")[2], canonicalPath: clean };
  }
  if (clean === "/mine") {
    return { section: "mine", explorerTab: "overview", canonicalPath: "/mine/" };
  }
  if (clean === "/guide") {
    return { section: "guide", explorerTab: "overview", canonicalPath: "/guide" };
  }
  if (clean === "/whitepaper") {
    return { section: "whitepaper", explorerTab: "overview", canonicalPath: "/whitepaper" };
  }
  if (clean === "/legal") {
    return { section: "legal", explorerTab: "overview", canonicalPath: "/legal" };
  }
  // Legacy top-level aliases
  if (clean === "/addresses") {
    return { section: "explorer", explorerTab: "addresses", canonicalPath: "/explorer/addresses" };
  }
  if (clean === "/mempool") {
    return { section: "explorer", explorerTab: "mempool", canonicalPath: "/explorer/mempool" };
  }
  if (clean === "/status") {
    return { section: "explorer", explorerTab: "status", canonicalPath: "/explorer/status" };
  }
  if (clean === "/explorer") {
    const q = new URLSearchParams(search).get("q")?.trim();
    if (q) {
      return { section: "explorer", explorerTab: "detail", entityId: q, canonicalPath: `/explorer?q=${encodeURIComponent(q)}` };
    }
    return { section: "explorer", explorerTab: "overview", canonicalPath: "/explorer" };
  }
  if (clean === "/explorer/blocks") {
    return { section: "explorer", explorerTab: "blocks", canonicalPath: "/explorer/blocks" };
  }
  if (clean === "/explorer/transactions") {
    return { section: "explorer", explorerTab: "transactions", canonicalPath: "/explorer/transactions" };
  }
  if (clean === "/explorer/addresses") {
    return { section: "explorer", explorerTab: "addresses", canonicalPath: "/explorer/addresses" };
  }
  if (clean === "/explorer/mempool") {
    return { section: "explorer", explorerTab: "mempool", canonicalPath: "/explorer/mempool" };
  }
  if (clean === "/explorer/supply") {
    return { section: "explorer", explorerTab: "supply", canonicalPath: "/explorer/supply" };
  }
  if (clean === "/explorer/status") {
    return { section: "explorer", explorerTab: "status", canonicalPath: "/explorer/status" };
  }
  if (clean === "/explorer/charts") {
    return { section: "explorer", explorerTab: "charts", canonicalPath: "/explorer/charts" };
  }
  if (clean.startsWith("/explorer/block/")) {
    const id = decodeURIComponent(clean.slice("/explorer/block/".length));
    return { section: "explorer", explorerTab: "detail", entityKind: "block", entityId: id, canonicalPath: `/explorer/block/${encodeURIComponent(id)}` };
  }
  if (clean.startsWith("/explorer/tx/")) {
    const id = decodeURIComponent(clean.slice("/explorer/tx/".length));
    return { section: "explorer", explorerTab: "detail", entityKind: "tx", entityId: id, canonicalPath: `/explorer/tx/${encodeURIComponent(id)}` };
  }
  if (clean.startsWith("/explorer/address/")) {
    const id = decodeURIComponent(clean.slice("/explorer/address/".length));
    return { section: "explorer", explorerTab: "detail", entityKind: "address", entityId: id, canonicalPath: `/explorer/address/${encodeURIComponent(id)}` };
  }
  return { section: "notfound", explorerTab: "overview", canonicalPath: pathname };
}

export function routeTitle(parsed: ParsedRoute, version: string): string {
  if (parsed.section === "home") {
    return "U-PoW — Universal Proof of Work | Argon2d PoW & Post-Quantum Blockchain";
  }
  if (parsed.section === "pools") return parsed.entityId ? parsed.entityId + " | U-PoW mining pools" : "Mining pools | U-PoW";
  if (parsed.section === "mine") {
    return "Web Miner & Calculator — U-PoW (UPOW-TESTNET-2)";
  }
  if (parsed.section === "guide") {
    return `Integration & Operator Guide — U-PoW v${version}`;
  }
  if (parsed.section === "whitepaper") {
    return `Technical Whitepaper (v${version}) — U-PoW Post-Quantum Proof-of-Work Ledger`;
  }
  if (parsed.section === "legal") {
    return "Terms & Privacy — U-PoW Public Testnet";
  }
  if (parsed.section === "notfound") {
    return "Page Not Found — U-PoW";
  }
  const tabNames: Record<ExplorerTab, string> = {
    overview: "Block Explorer",
    blocks: "Blocks — Explorer",
    transactions: "Transactions — Explorer",
    addresses: "Address Rankings — Explorer",
    mempool: "Live Mempool — Explorer",
    supply: "Supply & Reward Schedule — Explorer",
    status: "Network Status & Archive Storage — Explorer",
    charts: "Charts — Explorer",
    detail: parsed.entityKind === "block"
      ? "Block Detail — Explorer"
      : parsed.entityKind === "tx"
        ? "Transaction Detail — Explorer"
        : parsed.entityKind === "address"
          ? "Address Detail — Explorer"
          : "Search Result — Explorer",
  };
  return `${tabNames[parsed.explorerTab]} — U-PoW (UPOW-TESTNET-2)`;
}

export function shortId(id: string | undefined | null, head = 10, tail = 8): string {
  if (!id) return "—";
  if (id.length <= head + tail + 3) return id;
  return `${id.slice(0, head)}…${id.slice(-tail)}`;
}

export function isValidUt21Fallback(addr: string): { ok: boolean; msg: string } {
  const s = addr.trim();
  if (s.startsWith("utn1")) return { ok: false, msg: "Retired UPOW-TESTNET-1 (utn1) address is incompatible." };
  if (s.length !== 89 || !s.startsWith(ADDRESS_PREFIX)) {
    return { ok: false, msg: "Enter a valid 89-character ut21... address." };
  }
  return { ok: true, msg: "Address format valid (canonical Bech32m check verified by gateway)." };
}

export function formatBlockAge(secs: number | null | undefined): string {
  if (secs === null || secs === undefined || !Number.isFinite(secs) || secs < 0) return "—";
  const total = Math.floor(secs);
  if (total < 60) return `${total}s ago`;
  if (total < 3600) {
    const m = Math.floor(total / 60);
    const s = total % 60;
    return `${m}m ${s}s ago`;
  }
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  return `${h}h ${m}m ago`;
}

export function formatTimestamp(unixSecs: number | null | undefined, mode: "utc" | "relative"): string {
  if (unixSecs === null || unixSecs === undefined || !Number.isFinite(unixSecs) || unixSecs <= 0) return "—";
  if (mode === "relative") {
    const age = Math.max(0, Math.floor(Date.now() / 1000) - Math.floor(unixSecs));
    return formatBlockAge(age);
  }
  const d = new Date(unixSecs * 1000);
  const formatted = new Intl.DateTimeFormat("en-US", {
    timeZone: "UTC",
    year: "numeric",
    month: "short",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
  }).format(d);
  return `${formatted} UTC`;
}

/** Escape spreadsheet formula injection characters (=, +, -, @, tab, CR) and quote RFC 4180 CSV cells. */
export function escapeCsvCell(value: unknown): string {
  const raw = value === null || value === undefined ? "" : String(value);
  const safe = /^[=+\-@\t\r]/.test(raw) ? `'${raw}` : raw;
  return `"${safe.replace(/"/g, '""')}"`;
}

export function downloadJson(filename: string, data: unknown): void {
  const blob = new Blob([JSON.stringify(data, null, 2)], { type: "application/json;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

export function downloadCsv(filename: string, headers: string[], rows: unknown[][]): void {
  const lines = [
    headers.map(escapeCsvCell).join(","),
    ...rows.map((row) => row.map(escapeCsvCell).join(",")),
  ];
  const blob = new Blob([lines.join("\r\n") + "\r\n"], { type: "text/csv;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}

export function plural(count: number | null | undefined, singular: string, pluralWord?: string): string {
  if (count === null || count === undefined || !Number.isFinite(count)) return `Unknown ${pluralWord ?? singular + "s"}`;
  return `${count.toLocaleString("en-US")} ${count === 1 ? singular : (pluralWord ?? singular + "s")}`;
}
