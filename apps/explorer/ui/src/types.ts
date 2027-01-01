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

export interface StorageStatus {
  db_file_bytes?: number | null;
  wal_file_bytes?: number | null;
  shm_file_bytes?: number | null;
  sqlite_files_bytes?: number | null;
  spool_bytes?: number | null;
  spool_bytes_measured?: number | null;
  total_storage_bytes?: number | null;
  utxo_count?: number | null;
  canonical_chain_bytes?: number | null;
  archive_storage_bytes?: number | null;
  pruned_storage_bytes?: number | null;
  effective_retention_mode?: "archive" | "archive_with_prior_pruning" | "pruned" | string | null;
  measured_at_unix?: number | null;
  block_count?: number | null;
  header_count?: number | null;
  pruned_block_count?: number | null;
  allocated_bytes?: number | null;
  reusable_bytes?: number | null;
  owner_index_enabled?: boolean | null;
}

export interface RewardInfoDto {
  height: number;
  current_subsidy_upow: number;
  next_reduction_height: number | null;
  remaining_blocks: number | null;
  next_subsidy_upow: number | null;
  tail_active: boolean;
  tail_start_height: number;
  pre_tail_gross_upow: number;
  schedule_id: string;
}

export interface DashboardResponse {
  version: string;
  git_revision?: string;
  sources?: string[];
  source: string;
  network: string;
  chain_id?: string | null;
  genesis_id?: string | null;
  updated: number;
  live: boolean;
  active: BlockSummary;
  candidate?: Record<string, unknown> | null;
  other_active?: { height?: number; id?: string } | null;
  same_tip?: boolean | null;
  comparison_state?: "agreed" | "tip_mismatch" | "comparison_unavailable";
  peers: number | null;
  active_nodes_count: number | null;
  active_nodes_scope: string;
  mempool: number | null;
  spool_bytes?: number | null;
  pruned_below: number;
  storage?: StorageStatus;
  minted_atomic: string;
  burned_atomic: string;
  supply: {
    minted_atomic: string;
    burned_atomic: string;
    circulating_atomic: string;
    max_supply: string;
    schedule_id: string;
  };
  reward_info?: RewardInfoDto;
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
  schema_version?: string;
  version: string;
  git_revision?: string;
  network: string;
  observed_at_unix: number;
  source_count: number;
  independent_comparison: boolean;
  same_tip?: boolean | null;
  comparison_state?: "agreed" | "tip_mismatch" | "comparison_unavailable";
  components: Record<string, string>;
  short_window_hashrate?: ShortWindowHashrate;
  active_height: number | null;
  active_tip_id?: string | null;
  sync_stage: string;
  peer_count: number | null;
  storage_health: string;
  scope_note: string;
}

export interface SupplyResponse {
  version: string;
  network: string;
  height: number;
  pruned_below_height: number;
  max_supply: string;
  zero_premine: boolean;
  minted_atomic: string;
  burned_atomic: string;
  circulating_atomic: string;
  reward_info: RewardInfoDto;
  tail_annual_upow: number;
  annual_inflation_rate: number | null;
  net_inflation_rate: number | null;
  history_note: string;
}

export interface ChartsResponse {
  version: string;
  window_blocks: number;
  series: Array<{
    height: number;
    time: number;
    bytes: number | null;
    utilization_pct: number | null;
    relative_difficulty: string | null;
    tx_count: number | null;
  }>;
  miner_distribution: Array<{ address: string; blocks: number }>;
  note: string;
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

export interface BlocksPagedResponse {
  snapshot_height: number;
  snapshot_block_id: string;
  total_blocks: number;
  offset: number;
  limit: number;
  rows: BlockSummary[];
  previous_offset: number | null;
  next_offset: number | null;
}

export interface TransactionsPagedResponse {
  snapshot_height: number;
  snapshot_block_id: string;
  history_complete: boolean;
  total_transactions: number;
  offset: number;
  limit: number;
  kind: "all" | "transfer" | "burn" | "reward";
  rows: RecentTxSummary[];
  previous_offset: number | null;
  next_offset: number | null;
}

export interface MempoolResponse {
  source?: string;
  available: boolean;
  tx_count?: number;
  total?: number;
  offset?: number;
  limit?: number;
  complete?: boolean;
  rows: Array<Record<string, unknown>>;
  next_offset?: number | null;
  previous_offset?: number | null;
}

export interface DocPayload {
  title: string;
  version: string;
  network: string;
  updated_unix: number;
  markdown: string;
}
