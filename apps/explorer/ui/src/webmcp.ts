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

/**
 * Registers read-only U-PoW tools using the WebMCP `navigator.modelContext` convention
 * when running inside an agentic browser that exposes it.
 */
export function registerUpowWebMcpTools(): void {
  if (typeof navigator === "undefined" || typeof navigator.modelContext?.registerTool !== "function") {
    return;
  }
  const register = navigator.modelContext.registerTool.bind(navigator.modelContext);

  const tools: ModelContextTool[] = [
    {
      name: "upow_get_network_status",
      description: "Return live U-PoW UPOW-TESTNET-2 status, block height, comparison state, peer count, and 12-interval estimated network hashrate.",
      inputSchema: { type: "object", properties: {} },
      execute: async () => {
        const res = await fetch("/api/status", { cache: "no-store" });
        return await res.json();
      },
    },
    {
      name: "upow_get_supply",
      description: "Return exact u128 minted, burned, circulating supply, and smooth-6y-annual reward info.",
      inputSchema: { type: "object", properties: {} },
      execute: async () => {
        const res = await fetch("/api/supply", { cache: "no-store" });
        return await res.json();
      },
    },
    {
      name: "upow_search_chain",
      description: "Search a U-PoW block height, 96-hex block/transaction ID, or ut21 Bech32m address (corresponds to /explorer/block/:id, /explorer/tx/:id, /explorer/address/:addr).",
      inputSchema: {
        type: "object",
        properties: { q: { type: "string", description: "Block height, block ID, tx ID, or ut21 address" } },
        required: ["q"],
      },
      execute: async (args) => {
        const q = String(args.q ?? "").trim();
        const res = await fetch(`/api/search?q=${encodeURIComponent(q)}`, { cache: "no-store" });
        return await res.json();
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
          limit: { type: "integer", minimum: 1, maximum: 100 },
        },
      },
      execute: async (args) => {
        const qs = new URLSearchParams({
          tab: String(args.tab ?? "balances"),
          window: String(args.window ?? "all"),
          limit: String(args.limit ?? 25),
        });
        const res = await fetch(`/api/addresses?${qs.toString()}`, { cache: "no-store" });
        return await res.json();
      },
    },
    {
      name: "upow_get_reward_schedule",
      description: "Compute exact U-PoW smooth-6y-annual reward schedule state for a given block height (/explorer/supply).",
      inputSchema: {
        type: "object",
        properties: { height: { type: "integer", minimum: 0 } },
        required: ["height"],
      },
      execute: async (args) => {
        const h = BigInt(Math.max(0, Math.floor(Number(args.height ?? 0))));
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
          hashrate_hps: { type: "number", minimum: 0 },
          network_hashrate_hps: { type: "number", minimum: 0.0001 },
          current_height: { type: "integer", minimum: 0 },
          uptime_pct: { type: "number", minimum: 0, maximum: 100 },
        },
        required: ["hashrate_hps", "network_hashrate_hps", "current_height"],
      },
      execute: async (args) =>
        projectMiningRewards({
          hashrateValue: Number(args.hashrate_hps),
          unit: "H/s",
          networkHashrateHps: Number(args.network_hashrate_hps),
          currentHeight: BigInt(Math.max(0, Math.floor(Number(args.current_height)))),
          uptimePct: args.uptime_pct !== undefined ? Number(args.uptime_pct) : 100,
          mode: "additional",
          networkState: "live",
        }),
    },
  ];

  for (const tool of tools) {
    try {
      register(tool);
    } catch {
      // Ignore duplicate registration in strict mode remounts
    }
  }
}
