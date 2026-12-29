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

export interface ShortWindowHashrate {
  display_state: "live" | "warming_up" | "stale" | "unavailable";
  estimated_hps: number | null;
  interval_count: number;
  elapsed_seconds: number | null;
  avg_block_seconds: number | null;
  tip_age_secs: number | null;
  scope_note: string;
}

export interface RecentTxSummary {
  txid: string;
  height: number;
  block_id: string;
  kind: string;
  confirmations: number;
  transferred_atomic?: string | null;
  output_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  frame_bytes: number;
  senders?: Array<{ address: string; atomic: string }>;
  outputs?: Array<{ address: string; atomic: string; kind: string }>;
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
  short_window_hashrate?: ShortWindowHashrate;
  work_per_second: number | null;
  average_block_seconds: number | null;
  sample_blocks: number;
  blocks: BlockSummary[];
  transactions?: RecentTxSummary[];
}

export interface StatusResponse {
  version: string;
  network: string;
  observed_at_unix: number;
  source_count: number;
  independent_comparison: boolean;
  components: Record<string, string>;
  short_window_hashrate?: ShortWindowHashrate;
  active_height: number | null;
  sync_stage: string;
  peer_count: number | null;
  storage_health: string;
  scope_note: string;
}

export interface AddressesRankingResponse {
  tab: "balances" | "blocks" | "transfers";
  window: "24h" | "7d" | "30d" | "all";
  sort: string;
  dir: "asc" | "desc";
  height: number;
  snapshot_height: number;
  snapshot_block_id: string;
  snapshot_timestamp: number;
  coverage: "complete" | "partial";
  total_addresses: number;
  zero_balance_addresses: number;
  matched_addresses: number;
  history_complete: boolean;
  limit: number;
  offset: number;
  rows: Array<Record<string, unknown>>;
  next_offset: number | null;
  previous_offset: number | null;
}

export interface DocPayload {
  title: string;
  version: string;
  network: string;
  updated_unix: number;
  markdown: string;
}
