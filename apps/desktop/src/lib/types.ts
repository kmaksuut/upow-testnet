export interface TipSummaryDto {
  id: string;
  height: string;
  timestamp: string;
  work_hex: string;
}

export interface NodeStatusDto {
  network: string;
  chain_id: string;
  genesis_id: string;
  protocol_version: number;
  node_version: string;
  resource_profile: string;
  active_tip: TipSummaryDto;
  candidate_header_tip: TipSummaryDto | null;
  validation_origin: string;
  ready: boolean;
  syncing: boolean;
  archive_enabled: boolean;
  pruned_below_height: string;
  owner_index_enabled: boolean;
  peer_count: number;
  configured_peer_count: number;
  mempool_tx_count: number;
  orphan_count: number;
  deferred_future_count: number;
  spool_used_bytes: string;
  spool_max_bytes: string;
  state_version: string;
  storage_revision: string;
  poisoned: boolean;
  last_error: string | null;
  fetched_at_unix: string;
}

export interface BootstrapResultDto {
  mode: string;
  data_dir: string;
  api_addr: string;
  node_pid: number;
  miner_pid: number | null;
  configured_peers: string[];
  miner_started_idle: boolean;
  message: string;
}

export interface LocalWalletInfoDto {
  exists: boolean;
  address: string | null;
  owner_hex: string | null;
  wallet_file: string;
  secure_store_backend: string;
  auto_unlocked: boolean;
  needs_passphrase_setup: boolean;
  message: string;
}

export interface FeeEstimateDto {
  fee_atomic: string;
  fee_per_byte_num: string;
  fee_per_byte_den: string;
  estimated_tx_bytes: number;
  source: string;
  note: string;
}

export interface DesktopProfileConfig {
  network_profile: string;
  peers: string[];
  storage_profile: string;
  archive: boolean;
  owner_index: boolean;
  pilot_name?: string | null;
  pilot_profile_version?: number | null;
  gateway_https_url?: string | null;
  vpn_mode?: string | null;
  node_role: string;
  owner_label?: string | null;
  profile_sha3_384?: string | null;
  attached_runtime_path?: string | null;
  app_mode?: string | null;
  miner_enabled_pref?: boolean;
  serve_peers?: boolean;
  sidebar_collapsed?: boolean;
}

export interface PortableRecoveryExportDto {
  account_id: string;
  label: string;
  address: string;
  recovery_code: string;
  keystore_json: string;
}

export interface RecentBlockSummaryDto {
  height: number;
  block_id: string;
  parent_id: string;
  timestamp: number;
  tx_count: number;
  raw_bytes: number;
  miner_address: string | null;
  miner_owner_hex: string | null;
  reward_atomic: string;
  total_fees_atomic: string;
  total_burn_atomic: string;
  target_hex: string;
  work_hex: string;
  status: string;
}

export interface RecentBlocksPageDto {
  tip_height: number;
  tip_id: string;
  pruned_below_height: number;
  items: RecentBlockSummaryDto[];
}

export interface BlockDetailTxItemDto {
  txid: string;
  is_coinbase: boolean;
  fee_atomic: string;
  burn_atomic: string;
  input_count: number;
  output_count: number;
  total_output_atomic: string;
  sender_addresses: string[];
  recipient_addresses: string[];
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
  total_fees_atomic: string;
  total_burn_atomic: string;
  transactions: BlockDetailTxItemDto[];
}

export interface MempoolTxSummaryDto {
  txid: string;
  raw_bytes: number;
  fee_atomic: string;
  burn_atomic: string;
  fee_per_byte: number;
  input_count: number;
  output_count: number;
  received_unix_ms: number;
  confirmations: number;
  state: string;
}

export interface MempoolTxsPageDto {
  total: number;
  offset: number;
  limit: number;
  items: MempoolTxSummaryDto[];
}

export interface WalletAccountMeta {
  id: string;
  label: string;
  address: string;
  owner_hex: string;
  keystore_file: string;
  created_at_unix: number;
  is_legacy_default: boolean;
  auto_unlocked: boolean;
}

export interface WalletAccountsViewDto {
  active_account_id: string;
  accounts: WalletAccountMeta[];
  secure_store_backend: string;
  needs_passphrase_setup: boolean;
}

export interface TxReorgEvent {
  old_block_id: string;
  old_height: number;
  detected_at_tip_id: string;
  detected_at_tip_height: number;
  outcome_after_reorg: "reverted" | "returned_to_mempool" | "reconfirmed";
  detected_at_unix: number;
}

export type TxLifecycleStatus =
  | "pending"
  | "mempool_pending"
  | "confirmed"
  | "reorg_reverted"
  | "unknown"
  | "history_unavailable"
  | "unavailable"
  | "stale"
  | "ambiguous_timeout"
  | "rejected";

export interface ArchivedBranchRecord {
  block_id: string;
  height: number;
  tip_id?: string | null;
  branch_block1_id?: string | null;
  archived_at_unix: number;
}

export interface TrackedTxRecord {
  txid: string;
  account_id?: string | null;
  sender_address?: string | null;
  recipient: string;
  amount_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  submitted_at_height: number | null;
  submitted_at_unix: number;
  submitted_at_unix_ms?: number | null;
  node_accepted_unix_ms?: number | null;
  first_confirmed_unix_ms?: number | null;
  mempool_last_event?: string | null;
  mempool_last_reason?: string | null;
  status: TxLifecycleStatus;
  confirmed_block_id: string | null;
  confirmed_height: number | null;
  confirmations: number;
  last_verified_tip_id: string | null;
  last_verified_tip_height: number | null;
  last_verified_state_version: number | null;
  last_verified_at_unix: number | null;
  branch_block1_id?: string | null;
  archived_other_branch?: boolean;
  archived_branch_records?: ArchivedBranchRecord[];
  reorg_events: TxReorgEvent[];
  message: string;
}

export interface TxLifecycleDto {
  txid: string;
  status: TxLifecycleStatus;
  confirmations: number;
  block_id: string | null;
  block_height: number | null;
  tip_id: string | null;
  tip_height: string;
  stale: boolean;
  archived_other_branch?: boolean;
  reorg_events: TxReorgEvent[];
  message: string;
  submitted_at_unix_ms?: number | null;
  node_accepted_unix_ms?: number | null;
  first_confirmed_unix_ms?: number | null;
  mempool_last_event?: string | null;
  mempool_last_reason?: string | null;
}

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
  page_size: string;
  page_count: string;
  freelist_count: string;
  allocated_bytes: string;
  reusable_bytes: string;
}

export interface HeaderDto {
  block_id: string;
  parent_id: string;
  height: string;
  timestamp: string;
  target_hex: string;
  work_hex: string;
  cum_work_hex: string;
  status: string;
  state_version: string;
}

export interface BlockMetaDto {
  block_id: string;
  parent_id: string;
  height: string;
  timestamp: string;
  tx_count: number;
  raw_bytes: number;
  state_version: string;
  status: string;
}

export interface MinerTelemetryDto {
  state: string;
  pause_reason: string | null;
  mode: string;
  payout_address: string | null;
  scratch_count_total: number;
  scratch_count_miner: number;
  worker_threads?: number;
  attempts_total: string;
  hashes_per_sec: number;
  job_id: string | null;
  job_age_ms: string;
  found_blocks: string;
  accepted_blocks: string;
  rejected_candidates: string;
  stale_jobs: string;
  pow_queue_depth: number;
  verify_wait_p95_ms: string;
  cpu_duty_pct: number;
  memory_pressure: string;
  thermal_status: string;
  power_source: string;
  node_connected: boolean;
  active_height: string;
  last_error: string | null;
  updated_at_unix: string;
}

export interface WalletBalanceDto {
  address: string;
  owner_hex: string;
  tip_id: string;
  tip_height: string;
  state_version: string;
  total_confirmed_atomic: string;
  mature_spendable_atomic: string;
  immature_coinbase_atomic: string;
  utxo_count: number;
  complete_snapshot: boolean;
}

export interface TransferPreviewDto {
  plan_json: string;
  recipient_address: string;
  send_amount_atomic: string;
  fee_atomic: string;
  burn_atomic: string;
  change_amount_atomic: string;
  input_count: number;
  state_version: string;
  tip_id: string;
}

export interface SignedSubmitResultDto {
  status: "mempool_accepted" | "ambiguous_timeout" | "rejected";
  txid: string | null;
  witness_id: string | null;
  message: string;
}

export interface RecentTransfer {
  txid: string;
  recipient: string;
  amountAtomic: string;
  feeAtomic: string;
  burnAtomic: string;
  status: TxLifecycleStatus;
  confirmations: number;
  blockId?: string | null;
  blockHeight?: number | null;
  stale?: boolean;
  livePending?: boolean;
  archivedOtherBranch?: boolean;
  reorgEvents?: TxReorgEvent[];
  message: string;
  submittedAtUnixMs?: number | null;
  nodeAcceptedUnixMs?: number | null;
  firstConfirmedUnixMs?: number | null;
  mempoolLastEvent?: string | null;
  mempoolLastReason?: string | null;
}

export function formatAtomicUpow(atomicStr: string): string {
  const n = BigInt(atomicStr || "0");
  const magnitude = n < 0n ? -n : n;
  const coin = 100_000_000n;
  const whole = magnitude / coin;
  const frac = (magnitude % coin).toString().padStart(8, "0");
  return `${n < 0n ? "−" : ""}${whole}.${frac}`;
}

export function parseDecimalToAtomic(raw: string): bigint | null {
  const t = raw.trim();
  if (!/^\d+(\.\d{1,8})?$/.test(t)) return null;
  const [w, f = ""] = t.split(".");
  return BigInt(w) * 100_000_000n + BigInt(f.padEnd(8, "0"));
}
