export interface BlockSummary {
  height: number;
  block_id: string;
  time: number;
  parent_id: string;
  work: string;
  target: string;
  bytes: number | null;
  miner: { address: string; reward_atomic: string } | null;
  tx_count: number | null;
}

export interface DashboardResponse {
  version: string;
  source: string;
  network: string;
  chain_id?: string | null;
  genesis_id?: string | null;
  updated: number;
  live: boolean;
  active: BlockSummary;
  peers: number | null;
  active_nodes_count: number | null;
  active_nodes_scope: string;
  mempool: number | null;
  pruned_below: number;
  minted_atomic: string;
  burned_atomic: string;
  supply: {
    minted_atomic: string;
    burned_atomic: string;
    circulating_atomic: string;
    max_supply: string;
    schedule_id: string;
  };
  relative_difficulty?: string | null;
  target_block_seconds: number;
  network_hashrate: Record<string, unknown>;
  work_per_second: number | null;
  average_block_seconds: number | null;
  sample_blocks: number;
  blocks: BlockSummary[];
}

export interface StatusResponse {
  version: string;
  network: string;
  observed_at_unix: number;
  source_count: number;
  independent_comparison: boolean;
  components: Record<string, string>;
  active_height: number | null;
  sync_stage: string;
  peer_count: number | null;
  storage_health: string;
  scope_note: string;
}

export interface SearchBlockResult {
  type: "block";
  height: number;
  block_id: string;
  parent_id: string;
  time: number;
  bytes: number | null;
  tx_count: number | null;
  canonical?: boolean;
  totals_scope?: string;
  subsidy_atomic?: string | null;
  total_fees_atomic?: string | null;
  total_miner_payout_atomic?: string | null;
  total_burned_atomic?: string | null;
  burn_op_count?: number | null;
  net_supply_change_atomic?: string | null;
  utilization_pct?: string | null;
  relative_difficulty?: string | null;
  next_offset: number | null;
  transactions: Array<{
    txid: string;
    kind: string;
    tx_version?: number;
    badges?: string[];
    fee_atomic: string;
    burn_atomic: string;
    output_atomic: string;
    frame_bytes: number;
  }>;
}
