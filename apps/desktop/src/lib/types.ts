export type NavTab =
  | "overview"
  | "wallet"
  | "policies"
  | "explorer"
  | "miner"
  | "settings";

export type WalletSubTab =
  | "history"
  | "send"
  | "burn"
  | "contacts";

export interface StorageStatusDto {
  db_role: string;
  validation_origin: string;
  active_height: string;
  state_version: string;
  storage_revision: string;
  utxo_count: string;
  header_count: string;
  block_count: string;
  pruned_block_count: string;
  undo_count: string;
  pruned_below_height: string;
  owner_index_enabled: boolean;
  db_file_bytes: string;
  wal_file_bytes: string;
  shm_file_bytes: string;
  spool_bytes: string;
  sqlite_files_bytes?: string | null;
  total_storage_bytes?: string | null;
  spool_bytes_measured?: string | null;
  effective_retention_mode?: string | null;
  archive_storage_bytes?: string | null;
  pruned_storage_bytes?: string | null;
  measured_at_unix?: string | null;
  page_size: string;
  page_count: string;
  freelist_count: string;
  allocated_bytes: string;
  reusable_bytes: string;
}

export interface BlockDetailOutputDto {
  address: string;
  amount_atomic: string;
}

export interface BlockDetailTxItemDto {
  txid: string;
  is_coinbase: boolean;
  fee_atomic: string;
  burn_atomic: string;
  input_count: number | null;
  output_count: number;
  total_output_atomic: string;
  transferred_atomic?: string | null;
  sender_addresses: string[];
  recipient_addresses: string[];
  outputs?: BlockDetailOutputDto[];
}

export interface BlockDetailDto {
  height: number;
  block_id: string;
  parent_id: string;
  timestamp: number;
  raw_bytes: number;
  pruned: boolean;
  target_hex: string;
  work_hex: string;
  tx_count: number;
  total_fees_atomic: string | null;
  total_burn_atomic: string | null;
  transactions: BlockDetailTxItemDto[];
}

export interface NodeStatus {
  network: string;
  node_version: string;
  active_tip: { id: string; height: string; timestamp: string; work_hex: string };
  ready: boolean;
  syncing: boolean;
  archive_enabled: boolean;
  peer_count: number;
  mempool_tx_count: number;
  poisoned: boolean;
  pruned_below_height: string;
}

export interface WalletAccount {
  id: string;
  label: string;
  address: string;
  owner_hex?: string;
  auto_unlocked?: boolean;
  password_protected?: boolean;
  watch_only?: boolean;
}

export interface WalletAccountsViewDto {
  active_account_id: string;
  accounts: WalletAccount[];
  secure_store_backend: string;
  needs_passphrase_setup: boolean;
}

export interface AccountSigningCapabilityDto {
  account_id: string;
  exists: boolean;
  auto_unlocked: boolean;
  password_protected: boolean;
  requires_passphrase: boolean;
  watch_only: boolean;
  secure_store_backend: string;
  next_action: string;
}

export interface RecentBlockSummary {
  height: number;
  block_id: string;
  raw_bytes?: number;
  tx_count?: number;
  target_hex?: string;
  timestamp?: number;
  work_hex?: string;
}

export interface RecentBlocksPageDto {
  tip_height: number;
  tip_id: string;
  pruned_below_height: number;
  items: RecentBlockSummary[];
}

export interface MempoolTxItem {
  txid: string;
  raw_bytes: number;
  fee_atomic: string;
  burn_atomic: string;
  fee_per_byte: number;
  input_count: number;
  output_count: number;
  received_unix_ms: number;
  state: string;
}

export interface MempoolTxsPageDto {
  total: number;
  offset: number;
  limit: number;
  items: MempoolTxItem[];
}

export interface MinerTelemetryDto {
  state: string;
  pause_reason?: string | null;
  mode: string;
  payout_address?: string | null;
  scratch_count_total: number;
  scratch_count_miner: number;
  worker_threads: number;
  attempts_total: string;
  hashes_per_sec: number;
  job_id?: string | null;
  job_age_ms: string;
  found_blocks: string;
  accepted_blocks: string;
  rejected_candidates: string;
  stale_jobs: string;
  cpu_duty_pct: number;
  node_connected: boolean;
  active_height: string;
  last_error?: string | null;
}

export interface WalletBalanceDto {
  total_confirmed_atomic: string;
  mature_spendable_atomic: string;
  immature_coinbase_atomic: string;
  utxo_count: number;
}

export interface BalanceHistoryEvent {
  txid: string;
  block_height: number;
  block_id?: string | null;
  timestamp_unix: number;
  kind: string;
  received_atomic: string;
  sent_atomic: string;
  mining_reward_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  delta_atomic: string;
  is_internal_transfer: boolean;
  is_change_only: boolean;
  confirmed: boolean;
}

export interface BalanceHistoryDto {
  isolation_key: string;
  range: string;
  schema_version: number;
  available_atomic: string;
  confirmed_atomic: string;
  pending_atomic: string;
  immature_atomic: string;
  reserved_atomic: string;
  total_in_atomic: string;
  total_out_atomic: string;
  mining_rewards_atomic: string;
  fees_paid_atomic: string;
  burned_atomic: string;
  net_change_atomic: string;
  points: Array<{
    timestamp_unix: number;
    height: number;
    balance_atomic: string;
    delta_atomic: string;
    inflow_atomic?: string;
    outflow_atomic?: string;
    reward_atomic?: string;
    fee_atomic?: string;
    burn_atomic?: string;
    kind?: string;
    tx_count?: number;
  }>;
  events: BalanceHistoryEvent[];
  last_synced_height: number;
  total_events?: number;
  page_offset?: number;
  page_limit?: number;
  has_more?: boolean;
  oldest_cached_height?: number;
  backfill_incomplete?: boolean;
}

export interface ContactEntry {
  id: string;
  label: string;
  address: string;
  note?: string;
}

export interface DesktopUpdatePrefs {
  channel: "stable" | "beta" | "nightly";
  auto_download: boolean;
  skipped_version?: string | null;
  install_on_exit_version?: string | null;
  remind_later_until_unix?: number | null;
}

export interface UpdateCheckOutcome {
  eligible: boolean;
  reason: string;
  version: string;
  channel: string;
  skipped?: boolean;
  deferred_until_exit?: boolean;
}

export interface PrereleaseUpdateCheckDto {
  available: boolean;
  current_version: string;
  latest_version: string | null;
  release_tag: string | null;
  asset_name: string | null;
  download_url: string | null;
  sha256: string | null;
  release_notes: string | null;
  mining_active: boolean;
  reason: string;
}

export interface FeeTierEstimateDto {
  framed_bytes: number;
  min_consensus_uni: number;
  economy_uni: number;
  normal_uni: number;
  priority_uni: number;
  occupancy_pct: number;
  note: string;
}

export interface TrackedTransferItemDto {
  txid: string;
  status: string;
  confirmations: number;
  can_speed_up?: boolean;
  replaced_by_txid?: string | null;
  message?: string;
}

export interface SimulationReportDto {
  eligible: boolean;
  intent: string;
  spend_height: string;
  estimated_frame_bytes: number;
  min_fee_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  total_recipients_atomic: string;
  change_atomic: string;
  total_debit_atomic: string;
  gross_outputs_atomic: string;
  external_payments_atomic: string;
  self_return_atomic: string;
  immediate_available_after_atomic: string;
  balance_before_atomic: string;
  balance_after_atomic: string;
  network: string;
  chain_id_hex: string;
  tip_id_hex?: string | null;
  tip_height?: string | null;
  state_version?: string | null;
  live_evidence: boolean;
  outputs_count: number;
  inputs_count: number;
  warnings: string[];
  blockers: string[];
}

export interface DraftSummaryDto {
  draft_id: string;
  account_id: string;
  intent: string;
  recipient_summary: string;
  send_amount_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  change_amount_atomic: string;
  input_count: number;
  output_count: number;
  estimated_frame_bytes: number;
  fee_source: string;
  tip_id_hex: string;
  tip_height: string;
  state_version: string;
  simulation: SimulationReportDto;
}

export interface RbfPreviewDto {
  rbf_draft_id: string;
  account_id: string;
  original_txid: string;
  old_fee_atomic: string;
  new_fee_atomic: string;
  fee_delta_atomic: string;
  old_change_atomic: string;
  new_change_atomic: string;
  old_bytes: number;
  new_bytes: number;
  input_count: number;
  bump_pct: number;
  added_spare_utxo: boolean;
}

export interface JournalEntryDto {
  approval_key: string;
  account_id: string;
  intent: string;
  state: string;
  txid_hex?: string | null;
  recipient_summary: string;
  amount_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  created_unix: number;
  updated_unix: number;
  last_error?: string | null;
  last_http_status?: number | null;
  retry_after_unix?: number | null;
  raw_tx_hex?: string | null;
  retry_attempts?: number;
}

export interface UpdateStepStatusDto {
  stage: "checked" | "downloaded" | "verified" | "installed" | "up_to_date" | "indeterminate" | "rejected";
  channel: string;
  version: string | null;
  asset_name: string | null;
  byte_size: string | null;
  sha384_hex: string | null;
  release_sequence: string | null;
  key_id_hex: string | null;
  mining_active: boolean;
  sfx_v4_ok: boolean;
  reason: string;
}
