import { halvingScheduleState, projectMiningRewards } from "@upow/network-model";

interface ModelContextTool {
  name: string;
  description: string;
  inputSchema: Record<string, unknown>;
  execute: (args: Record<string, unknown>) => Promise<unknown>;
}

declare global {
  interface Navigator {
    modelContext?: {
      registerTool?: (tool: ModelContextTool) => void;
    };
  }
}

const registeredNames = new Set<string>();
let globalRegistered = false;

async function fetchJsonChecked(url: string): Promise<unknown> {
  const res = await fetch(url, { cache: "no-store" });
  if (!res.ok) {
    throw new Error(`Request failed (HTTP ${res.status})`);
  }
  return await res.json();
}

/**
 * Registers read-only U-PoW tools using the WebMCP `navigator.modelContext` convention
 * when running inside an agentic browser that exposes it. Never exposes wallet signing,
 * keys, sends, burns, admin commands, or miner start/consent actions.
 */
export function registerUpowWebMcpTools(): void {
  if (globalRegistered) return;
  if (typeof navigator === "undefined" || typeof navigator.modelContext?.registerTool !== "function") {
    return;
  }
  globalRegistered = true;
  const register = navigator.modelContext.registerTool.bind(navigator.modelContext);

  const tools: ModelContextTool[] = [
    {
      name: "upow_get_network_status",
      description: "Return live U-PoW UPOW-TESTNET-2 status, block height, comparison state, peer count, and 12-interval estimated network hashrate.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      execute: async () => await fetchJsonChecked("/api/status"),
    },
    {
      name: "upow_get_supply",
      description: "Return exact u128 minted, burned, circulating supply, and smooth-6y-annual reward info.",
      inputSchema: { type: "object", properties: {}, additionalProperties: false },
      execute: async () => await fetchJsonChecked("/api/supply"),
    },
    {
      name: "upow_search_chain",
      description: "Search a U-PoW block height, 96-hex block/transaction ID, or ut21 Bech32m address (corresponds to /explorer/block/:id, /explorer/tx/:id, /explorer/address/:addr).",
      inputSchema: {
        type: "object",
        properties: {
          q: {
            type: "string",
            minLength: 1,
            maxLength: 128,
            description: "Block height, block ID, tx ID, or ut21 address",
          },
        },
        required: ["q"],
        additionalProperties: false,
      },
      execute: async (args) => {
        const q = String(args.q ?? "").trim();
        if (!q || q.length > 128) {
          throw new Error("Invalid search query length (expected 1-128 characters).");
        }
        return await fetchJsonChecked(`/api/search?q=${encodeURIComponent(q)}`);
      },
    },
    {
      name: "upow_get_address_rankings",
      description: "Fetch snapshot-pinned U-PoW address rankings across balances, blocks mined, or outgoing transfers (/explorer/addresses).",
      inputSchema: {
        type: "object",
        properties: {
          tab: { type: "string", enum: ["balances", "blocks", "transfers"] },
          window: { type: "string", enum: ["24h", "7d", "30d", "all"] },
          offset: { type: "integer", minimum: 0, maximum: 1_000_000 },
          limit: { type: "integer", minimum: 1, maximum: 100 },
        },
        additionalProperties: false,
      },
      execute: async (args) => {
        const rawOff = args.offset !== undefined ? Number(args.offset) : 0;
        const rawLim = args.limit !== undefined ? Number(args.limit) : 25;
        const offset = Number.isFinite(rawOff) ? Math.max(0, Math.min(1_000_000, Math.floor(rawOff))) : 0;
        const limit = Number.isFinite(rawLim) ? Math.max(1, Math.min(100, Math.floor(rawLim))) : 25;
        const tab = ["balances", "blocks", "transfers"].includes(String(args.tab)) ? String(args.tab) : "balances";
        const win = ["24h", "7d", "30d", "all"].includes(String(args.window)) ? String(args.window) : "all";
        const qs = new URLSearchParams({
          tab,
          window: win,
          offset: String(offset),
          limit: String(limit),
        });
        return await fetchJsonChecked(`/api/addresses?${qs.toString()}`);
      },
    },
    {
      name: "upow_get_reward_schedule",
      description: "Compute exact U-PoW smooth-6y-annual reward schedule state for a given block height (/explorer/supply).",
      inputSchema: {
        type: "object",
        properties: { height: { type: "integer", minimum: 0, maximum: 1_000_000_000_000 } },
        required: ["height"],
        additionalProperties: false,
      },
      execute: async (args) => {
        const rawH = Number(args.height);
        if (!Number.isFinite(rawH) || rawH < 0 || rawH > 1_000_000_000_000) {
          throw new Error("Height must be a finite integer in [0, 1e12].");
        }
        const h = BigInt(Math.floor(rawH));
        const s = halvingScheduleState(h);
        return {
          schedule_id: "smooth-6y-annual",
          height: s.height.toString(),
          current_reward_upow: s.currentSubsidyUpow.toString(),
          next_reduction_height: s.nextReductionHeight?.toString() ?? null,
          remaining_blocks: s.remainingBlocks?.toString() ?? null,
          progress: s.progress,
          explanation: s.explanation,
        };
      },
    },
    {
      name: "upow_estimate_mining",
      description: "Estimate expected U-PoW solo mining blocks and rewards for a given CPU hashrate (read-only, never starts mining).",
      inputSchema: {
        type: "object",
        properties: {
          hashrate_hps: { type: "number", minimum: 0, maximum: 1e18 },
          network_hashrate_hps: { type: "number", minimum: 0.0001, maximum: 1e18 },
          current_height: { type: "integer", minimum: 0, maximum: 1_000_000_000_000 },
          uptime_pct: { type: "number", minimum: 0, maximum: 100 },
        },
        required: ["hashrate_hps", "network_hashrate_hps", "current_height"],
        additionalProperties: false,
      },
      execute: async (args) => {
        const hps = Number(args.hashrate_hps);
        const netHps = Number(args.network_hashrate_hps);
        const curH = Number(args.current_height);
        const uptime = args.uptime_pct !== undefined ? Number(args.uptime_pct) : 100;
        if (!Number.isFinite(hps) || hps < 0 || hps > 1e18) throw new Error("Invalid hashrate_hps");
        if (!Number.isFinite(netHps) || netHps < 0.0001 || netHps > 1e18) throw new Error("Invalid network_hashrate_hps");
        if (!Number.isFinite(curH) || curH < 0 || curH > 1_000_000_000_000) throw new Error("Invalid current_height");
        if (!Number.isFinite(uptime) || uptime < 0 || uptime > 100) throw new Error("Invalid uptime_pct");
        const est = projectMiningRewards({
          hashrateValue: hps,
          unit: "H/s",
          networkHashrateHps: netHps,
          currentHeight: BigInt(Math.floor(curH)),
          uptimePct: uptime,
          mode: "additional",
          networkState: "live",
        });
        return {
          ...est,
          // Ensure wide integer fields serialize losslessly
          current_height: BigInt(Math.floor(curH)).toString(),
        };
      },
    },
  ];

  for (const tool of tools) {
    if (registeredNames.has(tool.name)) continue;
    try {
      register(tool);
      registeredNames.add(tool.name);
    } catch (err) {
      // Surface sanitized diagnostic without leaking private context
      if (typeof console !== "undefined" && console.warn) {
        console.warn(`[WebMCP] Skipped registering tool "${tool.name}": ${err instanceof Error ? err.name : "error"}`);
      }
    }
  }
}
