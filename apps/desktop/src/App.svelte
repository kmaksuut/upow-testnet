<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { invoke } from "@tauri-apps/api/core";
  import logo from "../src-tauri/icons/icon.png";
  import ContextMenu, { type MenuItem } from "./lib/ContextMenu.svelte";
  import TitleBar from "./lib/TitleBar.svelte";
  import Tooltip from "./lib/Tooltip.svelte";
  import ChainCharts from "./lib/ChainCharts.svelte";
  import { animatePositiveIncrement, type CountUpState } from "./lib/countUp";
  import { renderQrSvgPath } from "./lib/qr";
  import {
    formatAtomicUpow,
    parseDecimalToAtomic,
    type BlockDetailDto,
    type BlockMetaDto,
    type BootstrapResultDto,
    type DesktopProfileConfig,
    type FeeEstimateDto,
    type HeaderDto,
    type LocalWalletInfoDto,
    type MempoolTxsPageDto,
    type MinerTelemetryDto,
    type NodeStatusDto,
    type PortableRecoveryExportDto,
    type RecentBlocksPageDto,
    type RecentTransfer,
    type SignedSubmitResultDto,
    type StorageStatusDto,
    type TrackedTxRecord,
    type TransferPreviewDto,
    type TxLifecycleDto,
    type WalletAccountMeta,
    type WalletAccountsViewDto,
    type WalletBalanceDto,
  } from "./lib/types";

  type Tab = "overview" | "wallet" | "activity" | "chain" | "miner" | "settings";
  type ChainSubTab = "blocks" | "txs" | "mempool";
  const tabs: { id: Tab; label: string; icon: string }[] = [
    { id: "overview", label: "Overview", icon: "M3 3h7v7H3z M14 3h7v7h-7z M3 14h7v7H3z M14 14h7v7h-7z" },
    { id: "wallet", label: "Wallet", icon: "M20 8V5H5a2 2 0 0 0 0 4h16v11H5a2 2 0 0 1-2-2V7 M21 13h-6v3h6" },
    { id: "activity", label: "Activity", icon: "M3 7h17l-4-4 M21 17H4l4 4" },
    { id: "chain", label: "Explorer", icon: "M11 3a8 8 0 1 0 .01 16A8 8 0 0 0 11 3 M17 17l5 5" },
    { id: "miner", label: "Solo miner", icon: "M14 2 4 14h7l-1 8 10-13h-7z" },
    { id: "settings", label: "Settings", icon: "M3 7h6m4 0h8M3 17h10m4 0h4M9 5h4v4H9zM13 15h4v4h-4z" },
  ];
  const headings: Record<Tab, string> = {
    overview: "Overview",
    wallet: "Wallet",
    activity: "Activity",
    chain: "Chain",
    miner: "Mining",
    settings: "Settings",
  };
  let msigThreshold = $state(2);
  let msigMembersText = $state("");
  let msigDescriptorOut = $state("");
  let tlMode = $state<"absolute_height" | "relative_blocks">("absolute_height");
  let tlBlocks = $state(144);
  let tlRecipient = $state("");
  let tlDescriptorOut = $state("");
  async function buildMsigDescriptor() {
    try {
      const members = msigMembersText.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean);
      const res = await invoke("create_multisig_descriptor", { threshold: Number(msigThreshold), members });
      msigDescriptorOut = JSON.stringify(res, null, 2);
    } catch (err) {
      msigDescriptorOut = String(err);
    }
  }
  async function buildTimelockDescriptor() {
    try {
      const res = await invoke("create_timelock_descriptor", { mode: tlMode, lockBlocks: Number(tlBlocks), recipient: tlRecipient.trim() });
      tlDescriptorOut = JSON.stringify(res, null, 2);
    } catch (err) {
      tlDescriptorOut = String(err);
    }
  }
  let activeTab: Tab = $state("overview");
  let chainSubTab: ChainSubTab = $state("blocks");
  let sidebarCollapsed = $state(false);
  let showConnection = $state(false);
  let connecting = $state(false);
  let bootstrapping = $state(true);
  let bootstrapInfo = $state<BootstrapResultDto | null>(null);
  let bootstrapError = $state("");
  let heightDeltas: number[] = $state([]);
  let heightSamples: { height: number; arrivedAtMs: number }[] = $state([]);
  let previousHeight: bigint | null = null;
  let displayTipHeight = $state("—");
  let displaySpendable = $state("—");
  const tipCountState: CountUpState = { value: 0, initialized: false, key: "" };
  const balCountState: CountUpState = { value: 0, initialized: false, key: "" };
  let cancelTipCount: () => void = () => undefined;
  let cancelBalCount: () => void = () => undefined;

  // Settings / role selection state
  type DesktopRole = "wallet" | "pruned_validator" | "archive_validator" | "attached_pilot";
  let roleBusy = $state(false);
  let roleNotice = $state("");
  let roleError = $state("");
  let showPruneConfirmModal = $state(false);
  let pruneNowAfterSwitch = $state(false);

  // Portable recovery state (Windows <-> Android UPOW-REC-v1)
  let recBackupCurrentPass = $state("");
  let recBackupNewPass = $state("");
  let recExportResult = $state<PortableRecoveryExportDto | null>(null);
  let recImportPayload = $state("");
  let recImportPass = $state("");
  let recImportLabel = $state("");
  let recImportLocalPass = $state("");
  let recBusy = $state(false);

  // Node-direct Chain state (works when Python Explorer is offline)
  let recentBlocks = $state<RecentBlocksPageDto | null>(null);
  let recentBlocksError = $state("");
  let recentBlocksLoading = $state(false);
  let selectedBlockDetail = $state<BlockDetailDto | null>(null);
  let blockDetailError = $state("");
  let txSearchQuery = $state("");
  let txSearchResult = $state<TxLifecycleDto | null>(null);
  let txSearchError = $state("");
  let mempoolPage = $state<MempoolTxsPageDto | null>(null);
  let mempoolError = $state("");
  let mempoolLoading = $state(false);

  // Advanced manual loopback override (auto-managed by launcher on startup).
  let apiAddr = $state("127.0.0.1:14202");
  let bearerTokenFile = $state("");
  let minerCtrlEndpoint = $state("\\\\.\\pipe\\upow-testnet-miner-ctrl");
  let minerCtrlTokenFile = $state("");
  let connectionEpoch = 0;

  let status = $state<NodeStatusDto | null>(null);
  let storage = $state<StorageStatusDto | null>(null);
  let miner = $state<MinerTelemetryDto | null>(null);
  let statusError = $state("");
  let storageError = $state("");
  let minerError = $state("");
  type ConnState = "disconnected" | "waiting_peers" | "offline" | "syncing" | "connected" | "not_ready" | "stale";
  let connState: ConnState = $state("disconnected");
  let lastGoodStatusMs = 0;

  // Chain lookup
  let headerQuery = $state("0");
  let headerResult = $state<HeaderDto | null>(null);
  let blockQuery = $state("");
  let blockResult = $state<BlockMetaDto | null>(null);
  let chainErr = $state("");

  // Miner controls (strictly opt-in; never auto-starts hashing)
  let payoutAddr = $state("");
  let miningMode: "single_scratch" | "two_scratch" | "multi_scratch" = $state("multi_scratch");
  let miningThreads: number = $state(0); // 0 = Auto
  let cpuDutyPct = $state(85);
  let minerActionMsg = $state("");
  let minerActionPending = $state(false);

  // Local wallet, multi-address accounts & pilot connection profile
  let connProfile = $state<DesktopProfileConfig | null>(null);
  let profileImportJson = $state("");
  let profileImportSha3 = $state("");
  let profileNotice = $state("");
  let profileErr = $state("");
  let manualPeer = $state("");
  let peerNotice = $state("");
  let addingPeer = $state(false);

  let localWallet = $state<LocalWalletInfoDto | null>(null);
  let walletAccounts = $state<WalletAccountMeta[]>([]);
  let activeAccountId = $state("default");
  let accountQueryEpoch = 0;
  let newAccountLabel = $state("");
  let newAccountPass = $state("");
  let showNewAccountForm = $state(false);
  let editingAccountId = $state<string | null>(null);
  let editingLabel = $state("");
  let setupPassphrase = $state("");
  let walletSetupBusy = $state(false);
  let importSrcPath = $state("");
  let importPassphrase = $state("");
  let importLabel = $state("");
  let backupOutPath = $state("");
  let walletNotice = $state("");
  let balanceStale = $state(false);
  let balanceLoading = $state(false);

  let walletAddr = $state("");
  let balance = $state<WalletBalanceDto | null>(null);
  let walletErr = $state("");
  let balanceError = $state("");

  // Send (normal flow: burn is STRICTLY 0 by default)
  let recipientAddr = $state("");
  let sendAmount = $state("1.0");
  let feeAmount = $state("0.00100000");
  let feeEstimate = $state<FeeEstimateDto | null>(null);
  let advancedBurnOpen = $state(false);
  let burnConfirmed = $state(false);
  let burnAmount = $state("0");
  let signPassphrase = $state("");
  let planOutPath = $state("");
  let preview = $state<TransferPreviewDto | null>(null);
  let signedPath = $state("");
  let submitResult = $state<SignedSubmitResultDto | null>(null);
  let submitting = $state(false);
  let recentTransfers = $state<RecentTransfer[]>([]);
  type Direction = "all" | "incoming" | "outgoing" | "reward";
  type ActivityRow = { txid: string; kind: Exclude<Direction, "all">; net_atomic: string; received_atomic: string; height: number; block_id: string; confirmations: number; fee_atomic?: string; burn_atomic?: string };
  type ActivityPage = { tip_height: number; history_complete: boolean; next_offset: number | null; source?: string; pruned_below_height?: number; history_from_height?: number; activity: ActivityRow[] };
  let activity = $state<ActivityPage | null>(null);
  let activityDirection = $state<Direction>("all");
  let activityOffset = $state(0);
  let activityError = $state("");
  let activityLoading = $state(false);
  let activityRequest = 0;
  let recentRefreshRunning = false;
  let lastWalletPoll = 0;

  let overviewInFlight = false;
  let storageInFlight = false;
  let minerInFlight = false;
  let backoffMs = 0;
  let overviewTimer: ReturnType<typeof setTimeout> | null = null;
  let storageTimer: ReturnType<typeof setTimeout> | null = null;
  let minerTimer: ReturnType<typeof setTimeout> | null = null;
  let destroyed = false;
  let viewport: HTMLDivElement;
  let screenMenuButton = $state<HTMLButtonElement>();
  let menu = $state<{ x: number; y: number; items: MenuItem[]; trigger: HTMLElement | null } | null>(null);
  let feedback = $state("");
  let feedbackTimer: ReturnType<typeof setTimeout> | undefined;

  const connectionLabels: Record<ConnState, string> = {
    disconnected: "Starting",
    waiting_peers: "Waiting for peers",
    offline: "Offline",
    syncing: "Syncing",
    connected: "Ready",
    not_ready: "Node not ready",
    stale: "Stale data",
  };
  const minerLabels: Record<string, string> = {
    idle: "Idle", running: "Running", paused: "Paused", stopped: "Stopped",
    waiting_for_sync: "Waiting for sync", stopping: "Stopping", error: "Error",
  };
  const txStatusLabels: Record<RecentTransfer["status"], string> = {
    pending: "Pending",
    mempool_pending: "Pending",
    confirmed: "Confirmed",
    reorg_reverted: "Reverted by reorg",
    unknown: "Not seen / dropped",
    history_unavailable: "History pruned",
    unavailable: "Status unavailable",
    stale: "Last known status (stale)",
    ambiguous_timeout: "Timed out · Status unknown",
    rejected: "Rejected",
  };

  const activeAccount = $derived(walletAccounts.find((a) => a.id === activeAccountId) ?? null);
  const receiveQr = $derived(walletAddr ? renderQrSvgPath(walletAddr) : null);
  const pendingTransfers = $derived(recentTransfers.filter((item) => item.livePending && !item.stale && !item.archivedOtherBranch));
  const archivedBranchTransfers = $derived(recentTransfers.filter((item) => item.archivedOtherBranch));

  const activityPeak = $derived(Math.max(1, ...heightDeltas.map(Math.abs)));
  const minerLabel = $derived(miner ? (minerLabels[miner.state] ?? miner.state) : "Disconnected");
  const effectiveBurnStr = $derived(advancedBurnOpen && burnConfirmed ? burnAmount.trim() || "0" : "0");
  const totalOutflowAtomic = $derived.by(() => {
    const a = parseDecimalToAtomic(sendAmount);
    const f = parseDecimalToAtomic(feeAmount);
    const b = parseDecimalToAtomic(effectiveBurnStr);
    if (a === null || f === null || b === null) return null;
    return (a + f + b).toString();
  });
  const syncProgressPct = $derived.by(() => {
    if (!status?.candidate_header_tip) return 0;
    const active = Number(status.active_tip.height);
    const cand = Number(status.candidate_header_tip.height);
    if (cand <= 0) return 0;
    return Math.max(0, Math.min(100, Math.round((active / cand) * 100)));
  });

  function showFeedback(message: string) {
    if (feedbackTimer) clearTimeout(feedbackTimer);
    feedback = message;
    feedbackTimer = setTimeout(() => (feedback = ""), 2600);
  }

  async function copyValue(value: string) {
    dismissMenu();
    try {
      await navigator.clipboard.writeText(value);
      showFeedback("Copied to clipboard.");
    } catch {
      showFeedback("Could not copy to clipboard.");
    }
  }

  function navigate(tab: Tab, setRoute = true) {
    if (setRoute) {
      const hash = `#/${tab}`;
      if (location.hash !== hash) location.hash = hash;
    }
    if (activeTab === tab) return;
    dismissMenu();
    activeTab = tab;
    if (viewport) viewport.scrollTop = 0;
    if (tab === "wallet") {
      void refreshFeeEstimate();
      if (walletAddr.trim()) void loadBalance();
    }
    if (tab === "overview" && walletAddr.trim()) void loadBalance(true);
    if (tab === "activity") void loadActivity(activityOffset);
    if (tab === "chain") {
      void loadRecentBlocks();
      void loadMempoolTxs(0);
    }
  }

  function syncRoute() {
    const requested = location.hash.slice(2);
    const tab = tabs.find((item) => item.id === requested)?.id ?? "overview";
    navigate(tab, false);
  }

  function dismissMenu(restoreFocus = false) {
    const trigger = menu?.trigger;
    menu = null;
    if (restoreFocus && trigger?.isConnected) trigger.focus({ preventScroll: true });
  }

  function refreshScreen() {
    if (activeTab === "chain") {
      void pollStorage();
      void loadRecentBlocks();
      void loadMempoolTxs(mempoolPage?.offset ?? 0);
      return;
    }
    if (activeTab === "miner") return void pollMiner();
    if (activeTab === "activity") return void loadActivity(activityOffset);
    if (activeTab === "wallet") {
      void refreshFeeEstimate();
      if (walletAddr.trim()) return void loadBalance();
    }
    void pollOverview();
    void pollMiner();
  }

  function showMenu(x: number, y: number, target: HTMLElement) {
    const items: MenuItem[] = [];
    const copyTarget = target.closest<HTMLElement>("[data-copy-value]");
    const value = copyTarget?.dataset.copyValue;
    const label = copyTarget?.dataset.copyLabel;
    const selection = window.getSelection();
    const selected = selection?.containsNode(target, true) ? selection.toString().trim() : "";

    if (value && label) items.push({ label, icon: "▢", run: () => void copyValue(value) });
    if (selected && selected !== value) items.push({ label: "Copy selection", icon: "▢", run: () => void copyValue(selected) });
    if (value && copyTarget?.hasAttribute("data-open-block")) {
      items.push({ label: "View block on chain", icon: "↗", run: () => {
        navigate("chain");
        headerQuery = value;
        void lookupHeader();
      } });
    }

    items.push(
      { label: "Refresh this page", icon: "↻", run: refreshScreen },
      { label: "Role settings", icon: "⚙", run: () => { navigate("settings"); } },
    );

    const focused = document.activeElement;
    const trigger = target.closest<HTMLElement>("button") ?? (focused instanceof HTMLElement && focused !== document.body ? focused : null);
    menu = { x, y, items, trigger };
  }

  function openContextMenu(event: MouseEvent) {
    const target = event.target;
    if (!(target instanceof HTMLElement) || isEditable(target)) return;
    event.preventDefault();
    if (target.closest(".context-menu")) return;
    showMenu(event.clientX, event.clientY, target);
  }

  function isEditable(target: HTMLElement) {
    return target.isContentEditable || Boolean(target.closest("input, textarea, select"));
  }

  function menuShortcut(event: KeyboardEvent) {
    if (menu || !(event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey))) return;
    const target = document.activeElement;
    if (!(target instanceof HTMLElement) || isEditable(target)) return;
    event.preventDefault();
    const anchor = target === document.body ? viewport : target;
    const rect = anchor.getBoundingClientRect();
    showMenu(rect.left + 8, target === document.body ? rect.top + 8 : rect.bottom + 4, anchor);
  }

  function openScreenMenu(event: MouseEvent & { currentTarget: HTMLButtonElement }) {
    if (menu) return dismissMenu(true);
    const rect = event.currentTarget.getBoundingClientRect();
    showMenu(rect.left, rect.bottom + 5, event.currentTarget);
  }

  function shortId(id: string) {
    return `${id.slice(0, 12)}…${id.slice(-8)}`;
  }

  function recordHeight(height: string) {
    const next = BigInt(height);
    const num = Number(next);
    if (previousHeight !== null) {
      heightDeltas = [...heightDeltas.slice(-21), Number(next - previousHeight)];
    }
    if (!heightSamples.length || heightSamples[heightSamples.length - 1].height !== num) {
      heightSamples = [...heightSamples.slice(-39), { height: num, arrivedAtMs: Date.now() }];
    }
    previousHeight = next;
    cancelTipCount();
    cancelTipCount = animatePositiveIncrement(
      tipCountState,
      num,
      `node:${connectionEpoch}`,
      (v) => { displayTipHeight = Math.round(v).toString(); },
    );
  }

  function applyLocalWalletAddress(info: LocalWalletInfoDto) {
    localWallet = info;
    if (info.address) {
      walletAddr = info.address;
      if (!payoutAddr.trim()) payoutAddr = info.address;
    }
  }

  function applyAccountsView(view: WalletAccountsViewDto, _preservePayout = true) {
    if (view.active_account_id !== activeAccountId) {
      accountQueryEpoch += 1;
      recentTransfers = [];
      preview = null;
      submitResult = null;
      signPassphrase = "";
      balance = null;
      balanceStale = false;
      balanceLoading = false;
      balanceError = "";
      activityRequest += 1;
      activity = null;
      activityError = "";
      activityOffset = 0;
      activityLoading = false;
    }
    walletAccounts = view.accounts;
    activeAccountId = view.active_account_id;
    const acct = view.accounts.find((a) => a.id === view.active_account_id);
    if (acct) {
      walletAddr = acct.address;
      localWallet = {
        exists: true,
        address: acct.address,
        owner_hex: acct.owner_hex,
        wallet_file: acct.keystore_file,
        secure_store_backend: view.secure_store_backend,
        auto_unlocked: acct.auto_unlocked,
        needs_passphrase_setup: false,
        message: "Account loaded",
      };
      if (!payoutAddr.trim()) payoutAddr = acct.address;
    }
    if (activeTab === "activity") void loadActivity(0);
  }

  async function loadConnProfile() {
    try {
      const p = await invoke<DesktopProfileConfig>("get_connection_profile");
      connProfile = p;
      sidebarCollapsed = Boolean(p.sidebar_collapsed);
    } catch {
      // Ignore if unavailable before bootstrap
    }
  }

  const effectiveRole = $derived<DesktopRole>(
    (connProfile?.app_mode as DesktopRole | null | undefined) ??
      (connProfile?.attached_runtime_path ? "attached_pilot" : "wallet"),
  );

  let sidebarSaving = false;
  async function toggleSidebar() {
    const next = !sidebarCollapsed;
    sidebarCollapsed = next;
    if (sidebarSaving || !connProfile?.app_mode) return;
    sidebarSaving = true;
    try {
      connProfile = await invoke<DesktopProfileConfig>("set_desktop_role", {
        appMode: connProfile.app_mode,
        minerEnabledPref: null,
        servePeers: null,
        sidebarCollapsed: next,
        confirmPrune: false,
      });
    } catch {
      // Keep local toggle even if profile cannot be saved right now
    } finally {
      sidebarSaving = false;
    }
  }

  async function selectRole(nextRole: DesktopRole, confirmPrune = false) {
    if (roleBusy) return;
    if (effectiveRole === "archive_validator" && nextRole === "pruned_validator" && !confirmPrune) {
      pruneNowAfterSwitch = false;
      showPruneConfirmModal = true;
      return;
    }
    roleBusy = true;
    roleError = "";
    roleNotice = "";
    try {
      const updated = await invoke<DesktopProfileConfig>("set_desktop_role", {
        appMode: nextRole,
        minerEnabledPref: null,
        servePeers: null,
        sidebarCollapsed: null,
        confirmPrune,
      });
      connProfile = updated;
      showPruneConfirmModal = false;
      if (nextRole === "wallet") {
        roleNotice = "Wallet mode saved. You can stop the managed node. Your wallet and node-data/ are preserved.";
      } else if (nextRole === "pruned_validator") {
        roleNotice = "Pruned node selected (512 blocks).";
        if (confirmPrune && pruneNowAfterSwitch) {
          try {
            await invoke("trigger_node_prune", { keepBlocks: 512 });
            roleNotice = "Pruned mode enabled. Requested removal of bodies older than 512 blocks.";
          } catch (pe) {
            roleNotice = `Role saved. Could not start pruning: ${String(pe)}`;
          }
        }
      } else if (nextRole === "archive_validator") {
        roleNotice = "Archive mode saved. Previously pruned bodies require a fresh download.";
      } else {
        roleNotice = "Use existing private node.";
      }
      if (nextRole !== "wallet") {
        void autoBootstrap();
      }
    } catch (e) {
      roleError = String(e);
    } finally {
      roleBusy = false;
    }
  }

  async function updateRoleToggle(field: "miner" | "serve_peers", value: boolean) {
    roleError = "";
    try {
      connProfile = await invoke<DesktopProfileConfig>("set_desktop_role", {
        appMode: effectiveRole,
        minerEnabledPref: field === "miner" ? value : null,
        servePeers: field === "serve_peers" ? value : null,
        sidebarCollapsed: null,
        confirmPrune: false,
      });
    } catch (e) {
      roleError = String(e);
    }
  }

  async function stopManagedLocalNode() {
    roleBusy = true;
    roleError = "";
    roleNotice = "";
    try {
      const msg = await invoke<string>("stop_managed_node");
      roleNotice = msg;
      status = null;
      storage = null;
      miner = null;
      connState = "disconnected";
      bootstrapInfo = null;
      displayTipHeight = "—";
    } catch (e) {
      roleError = String(e);
    } finally {
      roleBusy = false;
    }
  }

  async function exportPortableBackup() {
    if (recBusy || !activeAccountId) return;
    walletErr = "";
    walletNotice = "";
    recExportResult = null;
    recBusy = true;
    try {
      const exported = await invoke<PortableRecoveryExportDto>("export_portable_wallet_backup", {
        accountId: activeAccountId,
        currentPassphrase: recBackupCurrentPass || null,
        backupPassphrase: recBackupNewPass,
      });
      recBackupCurrentPass = "";
      recBackupNewPass = "";
      recExportResult = exported;
      walletNotice = "Encrypted backup ready. Recovery requires the backup file or code and its password.";
    } catch (e) {
      walletErr = String(e);
    } finally {
      recBusy = false;
    }
  }

  async function loadPortableBackupFile(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file) return;
    try {
      if (file.size > 64 * 1024) throw new Error("Wallet backup exceeds 64 KiB.");
      recImportPayload = (await file.text()).trim();
      walletErr = "";
    } catch (e) {
      walletErr = String(e);
    } finally {
      input.value = "";
    }
  }

  function downloadBackupJson(exp: PortableRecoveryExportDto) {
    const blob = new Blob([exp.keystore_json], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${exp.account_id}.wallet.json`;
    a.click();
    URL.revokeObjectURL(url);
    showFeedback("Encrypted .wallet.json downloaded.");
  }

  async function importPortableRecovery() {
    if (recBusy) return;
    walletErr = "";
    walletNotice = "";
    recBusy = true;
    try {
      const view = await invoke<WalletAccountsViewDto>("import_portable_wallet_recovery", {
        codeOrJson: recImportPayload.trim(),
        recoveryPassphrase: recImportPass,
        label: recImportLabel.trim() || `Restored ${walletAccounts.length + 1}`,
        localPassphrase: recImportLocalPass.trim() || null,
      });
      recImportPayload = "";
      recImportPass = "";
      recImportLabel = "";
      recImportLocalPass = "";
      applyAccountsView(view, true);
      walletNotice = "Verified and added the recovered account.";
      void loadBalance();
      void loadTrackedTransfers();
    } catch (e) {
      walletErr = String(e);
    } finally {
      recBusy = false;
    }
  }

  async function loadRecentBlocks(fromHeight?: number) {
    if (recentBlocksLoading) return;
    recentBlocksLoading = true;
    recentBlocksError = "";
    try {
      recentBlocks = await invoke<RecentBlocksPageDto>("fetch_chain_blocks", {
        fromHeight: fromHeight ?? null,
        limit: 20,
      });
    } catch (e) {
      recentBlocksError = String(e);
    } finally {
      recentBlocksLoading = false;
    }
  }

  async function openBlockDetail(blockId: string) {
    blockDetailError = "";
    selectedBlockDetail = null;
    chainSubTab = "blocks";
    try {
      selectedBlockDetail = await invoke<BlockDetailDto>("fetch_chain_block_detail", { blockId });
    } catch (e) {
      blockDetailError = String(e);
    }
  }

  async function searchTxById() {
    txSearchError = "";
    txSearchResult = null;
    const q = txSearchQuery.trim();
    if (!q) return;
    try {
      txSearchResult = await invoke<TxLifecycleDto>("check_tx_lifecycle", { txid: q });
    } catch (e) {
      txSearchError = String(e);
    }
  }

  async function loadMempoolTxs(offset = 0) {
    if (mempoolLoading) return;
    mempoolLoading = true;
    mempoolError = "";
    try {
      mempoolPage = await invoke<MempoolTxsPageDto>("fetch_mempool_txs", { offset, limit: 25 });
    } catch (e) {
      mempoolPage = null;
      mempoolError = String(e);
    } finally {
      mempoolLoading = false;
    }
  }

  async function connectManualPeer() {
    if (addingPeer || !manualPeer.trim()) return;
    addingPeer = true;
    peerNotice = "";
    try {
      await invoke("add_node_peer", { address: manualPeer.trim() });
      peerNotice = "Peer connected for this session.";
      void pollOverview();
    } catch (error) {
      peerNotice = String(error);
    } finally {
      addingPeer = false;
    }
  }

  async function importPilotProf() {
    profileErr = "";
    profileNotice = "";
    try {
      const saved = await invoke<DesktopProfileConfig>("import_connection_profile", {
        rawJson: profileImportJson.trim(),
        expectedSha3: profileImportSha3.trim() || null,
      });
      connProfile = saved;
      profileImportJson = "";
      profileImportSha3 = "";
      profileNotice = `Profile saved (${saved.peers.length} peers). Restart the node to reconnect.`;
    } catch (e) {
      profileErr = String(e);
    }
  }

  async function initWallet() {
    if (walletSetupBusy) return;
    walletSetupBusy = true;
    try {
      const info = await invoke<LocalWalletInfoDto>("init_or_load_local_wallet");
      applyLocalWalletAddress(info);
      const view = await invoke<WalletAccountsViewDto>("list_wallet_accounts");
      applyAccountsView(view, false);
      void loadTrackedTransfers();
    } catch (e) {
      walletErr = String(e);
    } finally {
      walletSetupBusy = false;
    }
  }

  async function selectAccount(accountId: string) {
    if (walletSetupBusy || accountId === activeAccountId) return;
    walletSetupBusy = true;
    walletErr = "";
    walletNotice = "";
    try {
      const view = await invoke<WalletAccountsViewDto>("set_active_wallet_account", { accountId });
      applyAccountsView(view, true); // NEVER alters miner payoutAddr!
      void loadBalance();
      void loadTrackedTransfers();
    } catch (e) {
      walletErr = String(e);
    } finally {
      walletSetupBusy = false;
    }
  }

  async function createNewAccount() {
    if (walletSetupBusy) return;
    walletSetupBusy = true;
    walletErr = "";
    walletNotice = "";
    try {
      const view = await invoke<WalletAccountsViewDto>("create_wallet_account", {
        label: newAccountLabel.trim() || `Account ${walletAccounts.length + 1}`,
        passphrase: newAccountPass.trim() || null,
      });
      newAccountLabel = "";
      newAccountPass = "";
      showNewAccountForm = false;
      applyAccountsView(view, true);
      walletNotice = "New independent encrypted account created.";
      void loadBalance();
      void loadTrackedTransfers();
    } catch (e) {
      walletErr = String(e);
    } finally {
      walletSetupBusy = false;
    }
  }

  async function saveAccountLabel(accountId: string) {
    if (walletSetupBusy || !editingLabel.trim()) return;
    walletSetupBusy = true;
    walletErr = "";
    try {
      const view = await invoke<WalletAccountsViewDto>("rename_wallet_account", {
        accountId,
        newLabel: editingLabel.trim(),
      });
      applyAccountsView(view, true);
      editingAccountId = null;
      editingLabel = "";
    } catch (e) {
      walletErr = String(e);
    } finally {
      walletSetupBusy = false;
    }
  }

  async function createWalletWithPass() {
    if (walletSetupBusy) return;
    walletSetupBusy = true;
    walletErr = "";
    try {
      const info = await invoke<LocalWalletInfoDto>("create_wallet_with_passphrase", {
        passphrase: setupPassphrase,
      });
      setupPassphrase = "";
      applyLocalWalletAddress(info);
      const view = await invoke<WalletAccountsViewDto>("list_wallet_accounts");
      applyAccountsView(view, false);
      walletNotice = info.message;
      void loadBalance();
    } catch (e) {
      walletErr = String(e);
    } finally {
      walletSetupBusy = false;
    }
  }

  async function importWallet() {
    if (walletSetupBusy) return;
    walletSetupBusy = true;
    walletErr = "";
    walletNotice = "";
    try {
      const view = await invoke<WalletAccountsViewDto>("import_wallet_account", {
        srcPath: importSrcPath.trim(),
        passphrase: importPassphrase,
        label: importLabel.trim() || `Imported ${walletAccounts.length + 1}`,
      });
      importPassphrase = "";
      importLabel = "";
      applyAccountsView(view, true);
      walletNotice = "Encrypted account verified and added.";
      void loadBalance();
      void loadTrackedTransfers();
    } catch (e) {
      walletErr = String(e);
    } finally {
      walletSetupBusy = false;
    }
  }

  async function backupWallet() {
    walletErr = "";
    walletNotice = "";
    try {
      const saved = await invoke<string>("backup_wallet_account", {
        accountId: activeAccountId,
        outPath: backupOutPath.trim(),
      });
      walletNotice = `Encrypted wallet backup saved: ${saved}`;
    } catch (e) {
      walletErr = String(e);
    }
  }

  async function refreshFeeEstimate() {
    try {
      const est = await invoke<FeeEstimateDto>("estimate_transfer_fee", { hasChange: true });
      feeEstimate = est;
      feeAmount = formatAtomicUpow(est.fee_atomic);
    } catch {
      // Keep user/default value if node is not connected yet
    }
  }

  async function loadTrackedTransfers() {
    const epoch = accountQueryEpoch;
    const aid = activeAccountId;
    try {
      const items = await invoke<TrackedTxRecord[]>("list_tracked_transfers", {
        accountId: aid,
      });
      if (epoch !== accountQueryEpoch) return;
      recentTransfers = items.map((r) => ({
        txid: r.txid,
        recipient: r.recipient,
        amountAtomic: r.amount_atomic,
        feeAtomic: r.fee_atomic,
        burnAtomic: r.burn_atomic,
        status: r.status,
        confirmations: r.confirmations,
        blockId: r.confirmed_block_id,
        blockHeight: r.confirmed_height,
        stale: r.status === "stale",
        archivedOtherBranch: Boolean(r.archived_other_branch),
        reorgEvents: r.reorg_events ?? [],
        message: r.message,
        submittedAtUnixMs: r.submitted_at_unix_ms ?? null,
        nodeAcceptedUnixMs: r.node_accepted_unix_ms ?? null,
        firstConfirmedUnixMs: r.first_confirmed_unix_ms ?? null,
        mempoolLastEvent: r.mempool_last_event ?? null,
        mempoolLastReason: r.mempool_last_reason ?? null,
      }));
    } catch {
      // Keep current list on transient IPC errors
    }
  }

  async function refreshRecentTransfers() {
    if (recentRefreshRunning) return;
    recentRefreshRunning = true;
    const epoch = accountQueryEpoch;
    const conn = connectionEpoch;
    try {
    for (const tx of recentTransfers.filter((item) => !item.archivedOtherBranch && ["pending", "mempool_pending", "ambiguous_timeout", "stale"].includes(item.status)).slice(0, 16)) {
      if (epoch !== accountQueryEpoch) return;
      if (!tx.txid) continue;
      try {
        const lc = await invoke<TxLifecycleDto>("check_tx_lifecycle", {
          txid: tx.txid,
        });
        if (epoch !== accountQueryEpoch || conn !== connectionEpoch) return;
        const index = recentTransfers.findIndex((current) => current.txid === tx.txid);
        if (index < 0) continue;
        recentTransfers[index] = {
          ...recentTransfers[index],
          status: lc.status,
          confirmations: lc.confirmations,
          blockId: lc.block_id,
          blockHeight: lc.block_height,
          stale: lc.stale,
          archivedOtherBranch: Boolean(lc.archived_other_branch),
          livePending: !lc.stale && !lc.archived_other_branch && (lc.status === "pending" || lc.status === "mempool_pending"),
          reorgEvents: lc.reorg_events ?? [],
          message: lc.message,
          submittedAtUnixMs: lc.submitted_at_unix_ms ?? null,
          nodeAcceptedUnixMs: lc.node_accepted_unix_ms ?? null,
          firstConfirmedUnixMs: lc.first_confirmed_unix_ms ?? null,
          mempoolLastEvent: lc.mempool_last_event ?? null,
          mempoolLastReason: lc.mempool_last_reason ?? null,
        };
      } catch {
        if (epoch !== accountQueryEpoch || conn !== connectionEpoch) return;
        const index = recentTransfers.findIndex((item) => item.txid === tx.txid);
        if (index >= 0) recentTransfers[index] = { ...recentTransfers[index], livePending: false };
      }
    }
    } finally {
      recentRefreshRunning = false;
    }
  }

  async function loadActivity(offset: number, quiet = false) {
    const address = walletAddr.trim();
    if (!address || (quiet && activityLoading)) return;
    const request = ++activityRequest;
    const conn = connectionEpoch;
    activityLoading = true;
    activityOffset = offset;
    if (!quiet) activity = null;
    try {
      const page = await invoke<ActivityPage>("fetch_wallet_activity", { address, offset, direction: activityDirection });
      if (request !== activityRequest || conn !== connectionEpoch) return;
      activity = page;
      activityError = "";
    } catch (error) {
      if (request === activityRequest && conn === connectionEpoch) activityError = String(error);
    } finally {
      if (request === activityRequest) activityLoading = false;
    }
  }

  function openActivityBlock(id: string) {
    blockQuery = id;
    navigate("chain");
    void openBlockDetail(id);
  }

  async function autoBootstrap() {
    bootstrapping = true;
    bootstrapError = "";
    try {
      const res = await invoke<BootstrapResultDto>("bootstrap_local_stack");
      bootstrapInfo = res;
      if (res.mode === "wallet_only") {
        status = null;
        storage = null;
        miner = null;
        connState = "disconnected";
        displayTipHeight = "—";
        return;
      }
      apiAddr = res.api_addr;
      void pollOverview();
      void pollStorage();
      void pollMiner();
      void refreshFeeEstimate();
    } catch (e) {
      bootstrapError = String(e);
      connState = "disconnected";
    } finally {
      bootstrapping = false;
    }
  }

  async function applyConnection() {
    if (connecting) return;
    connecting = true;
    connectionEpoch += 1;
    status = null;
    storage = null;
    miner = null;
    connState = "disconnected";
    backoffMs = 0;
    lastGoodStatusMs = 0;
    heightDeltas = [];
    previousHeight = null;
    headerResult = blockResult = null;
    balance = preview = submitResult = null;
    balanceLoading = false;
    balanceError = "";
    activityRequest += 1;
    activity = null;
    activityLoading = false;
    recentTransfers = recentTransfers.map((item) => ({...item, livePending: false}));
    statusError = storageError = minerError = chainErr = walletErr = "";
    try {
      await invoke("configure_connection", {
        apiAddr: apiAddr.trim(),
        bearerTokenFile: bearerTokenFile.trim() || null,
        minerCtrlEndpoint: minerCtrlEndpoint.trim() || null,
        minerCtrlTokenFile: minerCtrlTokenFile.trim() || null,
      });
      showConnection = false;
      connecting = false;
      void pollOverview();
      void pollStorage();
      void pollMiner();
      void refreshFeeEstimate();
    } catch (e) {
      statusError = String(e);
    } finally {
      connecting = false;
    }
  }

  async function pollOverview() {
    if (destroyed || connecting || overviewInFlight) return;
    if (overviewTimer) clearTimeout(overviewTimer);
    overviewInFlight = true;
    const epoch = connectionEpoch;
    try {
      const res = await invoke<NodeStatusDto>("fetch_node_status");
      if (epoch !== connectionEpoch) return;
      const tipChanged = res.active_tip.id !== status?.active_tip.id;
      status = res;
      recordHeight(res.active_tip.height);
      statusError = "";
      lastGoodStatusMs = Date.now();
      backoffMs = 0;
      const activeH = BigInt(res.active_tip.height);
      if (!res.ready || res.poisoned) {
        connState = "not_ready";
      } else if (res.syncing) {
        connState = "syncing";
      } else if (res.peer_count === 0 && res.configured_peer_count > 0) {
        connState = "offline";
      } else if (res.peer_count === 0 && activeH === 0n) {
        connState = "waiting_peers";
      } else {
        connState = "connected";
      }
      if ((activeTab === "wallet" || activeTab === "activity" || activeTab === "overview") &&
          (tipChanged || Date.now() - lastWalletPoll >= 10000)) {
        lastWalletPoll = Date.now();
        void loadBalance(true);
        if (activeTab === "activity") {
          if (activityOffset === 0) void loadActivity(0, true);
          if (recentTransfers.length > 0) void refreshRecentTransfers();
        }
      }
    } catch (e) {
      if (epoch !== connectionEpoch) return;
      const msg = String(e);
      statusError = msg;
      if (balance) balanceStale = true;
      connState = lastGoodStatusMs > 0 && Date.now() - lastGoodStatusMs < 15000 ? "stale" : "disconnected";
      backoffMs = Math.min(msg.includes("429") ? 10000 : 8000, backoffMs === 0 ? 2000 : backoffMs * 2);
    } finally {
      overviewInFlight = false;
      if (!destroyed) {
        const base = document.hidden ? 8000 : 2000;
        overviewTimer = setTimeout(pollOverview, Math.max(base, backoffMs));
      }
    }
  }

  async function pollStorage() {
    if (destroyed || connecting || storageInFlight) return;
    if (storageTimer) clearTimeout(storageTimer);
    storageInFlight = true;
    const epoch = connectionEpoch;
    try {
      const res = await invoke<StorageStatusDto>("fetch_storage_status");
      if (epoch !== connectionEpoch) return;
      storage = res;
      storageError = "";
    } catch (e) {
      if (epoch !== connectionEpoch) return;
      storageError = String(e);
    } finally {
      storageInFlight = false;
      if (!destroyed) {
        storageTimer = setTimeout(pollStorage, document.hidden ? 30000 : 10000);
      }
    }
  }

  async function pollMiner() {
    if (destroyed || connecting || minerInFlight) return;
    if (minerTimer) clearTimeout(minerTimer);
    minerInFlight = true;
    const epoch = connectionEpoch;
    try {
      const res = await invoke<MinerTelemetryDto>("fetch_miner_status");
      if (epoch !== connectionEpoch) return;
      miner = res;
      minerError = "";
    } catch (e) {
      if (epoch !== connectionEpoch) return;
      minerError = String(e);
    } finally {
      minerInFlight = false;
      if (!destroyed) {
        minerTimer = setTimeout(pollMiner, document.hidden ? 8000 : 2000);
      }
    }
  }

  async function lookupHeader() {
    chainErr = "";
    headerResult = null;
    try {
      headerResult = await invoke<HeaderDto>("fetch_header", { heightOrId: headerQuery.trim() });
    } catch (e) {
      chainErr = String(e);
    }
  }

  async function lookupBlock() {
    chainErr = "";
    blockResult = null;
    try {
      blockResult = await invoke<BlockMetaDto>("fetch_block_meta", { blockId: blockQuery.trim() });
    } catch (e) {
      chainErr = String(e);
    }
  }

  async function minerAction(action: "start" | "pause" | "resume" | "stop") {
    if (minerActionPending) return;
    minerActionPending = true;
    minerActionMsg = "";
    try {
      const res = await invoke<MinerTelemetryDto>("control_miner", {
        action,
        payoutAddress: payoutAddr.trim() || null,
        mode: miningMode,
        cpuDutyPct: Number(cpuDutyPct),
        threads: miningMode === "multi_scratch" ? miningThreads : null,
      });
      miner = res;
      minerError = "";
      minerActionMsg = minerLabels[res.state] ?? res.state;
    } catch (e) {
      minerError = String(e);
    } finally {
      minerActionPending = false;
    }
  }

  async function loadBalance(quiet = false) {
    const epoch = accountQueryEpoch;
    const conn = connectionEpoch;
    const addr = walletAddr.trim();
    if (!addr || balanceLoading) return;
    if (!quiet) balanceError = "";
    balanceLoading = true;
    try {
      const res = await invoke<WalletBalanceDto>("fetch_wallet_balance", {
        address: addr,
      });
      if (epoch !== accountQueryEpoch || conn !== connectionEpoch) return;
      balance = res;
      balanceStale = false;
      balanceError = "";
      const spendBi = BigInt(res.mature_spendable_atomic || "0");
      const whole = spendBi / 100_000_000n;
      const frac = (spendBi % 100_000_000n).toString().padStart(8, "0");
      const exactStr = `${whole}.${frac}`;
      const nextSpend = Number(exactStr);
      cancelBalCount();
      cancelBalCount = animatePositiveIncrement(
        balCountState,
        nextSpend,
        `acct:${activeAccountId}:node:${conn}`,
        (v) => { displaySpendable = v === nextSpend ? exactStr : v.toFixed(8); },
      );
    } catch (e) {
      if (epoch !== accountQueryEpoch || conn !== connectionEpoch) return;
      balanceError = String(e);
      if (balance) balanceStale = true;
    } finally {
      if (epoch === accountQueryEpoch && conn === connectionEpoch) balanceLoading = false;
    }
  }

  async function makePlan() {
    const epoch = accountQueryEpoch;
    walletErr = "";
    preview = null;
    submitResult = null;
    try {
      const burnToUse = advancedBurnOpen && burnConfirmed ? (burnAmount.trim() || "0") : "0";
      const plan = await invoke<TransferPreviewDto>("prepare_unsigned_plan", {
        senderAddress: walletAddr.trim(),
        recipientAddress: recipientAddr.trim(),
        amount: sendAmount.trim(),
        fee: feeAmount.trim(),
        burn: burnToUse,
        outPlanPath: planOutPath.trim() || null,
      });
      if (epoch === accountQueryEpoch) preview = plan;
    } catch (e) {
      if (epoch === accountQueryEpoch) walletErr = String(e);
    }
  }

  function recordSubmittedTransfer(res: SignedSubmitResultDto, p: TransferPreviewDto) {
    if (!res.txid) return;
    const statusMapped: RecentTransfer["status"] =
      res.status === "mempool_accepted"
        ? "pending"
        : res.status === "ambiguous_timeout"
          ? "ambiguous_timeout"
          : "rejected";
    const existing = recentTransfers.find((t) => t.txid === res.txid);
    if (!existing) {
      recentTransfers = [
        {
          txid: res.txid,
          recipient: p.recipient_address,
          amountAtomic: p.send_amount_atomic,
          feeAtomic: p.fee_atomic,
          burnAtomic: p.burn_atomic,
          status: statusMapped,
          livePending: statusMapped === "pending",
          confirmations: 0,
          message: res.message,
        },
        ...recentTransfers.slice(0, 9),
      ];
    }
  }

  async function confirmAndSendLocal() {
    if (submitting || !preview) return;
    submitting = true;
    walletErr = "";
    submitResult = null;
    const activePreview = preview;
    const epoch = accountQueryEpoch;
    try {
      const res = await invoke<SignedSubmitResultDto>("sign_and_submit_bound_plan", {
        expectedPlanJson: activePreview.plan_json,
        passphrase: signPassphrase.trim() || null,
        accountId: activeAccountId,
      });
      if (epoch !== accountQueryEpoch) return;
      signPassphrase = "";
      submitResult = res;
      recordSubmittedTransfer(res, activePreview);
      if (res.status === "mempool_accepted") {
        preview = null;
        void loadBalance();
      }
    } catch (e) {
      if (epoch === accountQueryEpoch) walletErr = String(e);
    } finally {
      submitting = false;
    }
  }

  async function submitSigned() {
    if (submitting) return;
    submitting = true;
    walletErr = "";
    submitResult = null;
    const activePreview = preview;
    const epoch = accountQueryEpoch;
    try {
      const res = await invoke<SignedSubmitResultDto>("verify_and_submit_signed_tx", {
        signedFilePath: signedPath.trim(),
        expectedPlanJson: activePreview?.plan_json ?? null,
      });
      if (epoch !== accountQueryEpoch) return;
      submitResult = res;
      if (activePreview) recordSubmittedTransfer(res, activePreview);
    } catch (e) {
      if (epoch === accountQueryEpoch) walletErr = String(e);
    } finally {
      submitting = false;
    }
  }

  onMount(() => {
    syncRoute();
    // Run local wallet initialization in parallel so node sync is never blocked.
    void loadConnProfile();
    void initWallet();
    void autoBootstrap();
  });

  onDestroy(() => {
    destroyed = true;
    cancelTipCount();
    cancelBalCount();
    if (overviewTimer) clearTimeout(overviewTimer);
    if (storageTimer) clearTimeout(storageTimer);
    if (minerTimer) clearTimeout(minerTimer);
  });
</script>

<svelte:window onkeydown={menuShortcut} oncontextmenu={openContextMenu} onhashchange={syncRoute} />



<div class="desktop-frame">
  <TitleBar onError={() => showFeedback("Could not complete window action.")} />
  <div class={["app-shell", { "sidebar-collapsed": sidebarCollapsed }]} bind:this={viewport} onscroll={() => dismissMenu()}>
  <aside class="sidebar">
    <div class="sidebar-head">
      <button class="brand" onclick={() => navigate("overview")} aria-label="U-PoW overview">
        <img class="brand-mark" src={logo} alt="" draggable="false" />
        {#if !sidebarCollapsed}
          <span><strong>U-PoW</strong><small>PUBLIC TESTNET</small></span>
        {/if}
      </button>
      <Tooltip text={sidebarCollapsed ? "Expand menu" : "Collapse menu"} align="start">
        {#snippet children(id)}
          <button
            class="sidebar-toggle"
            type="button"
            aria-label={sidebarCollapsed ? "Expand sidebar" : "Collapse sidebar"}
            aria-expanded={!sidebarCollapsed}
            aria-describedby={id}
            onclick={() => void toggleSidebar()}
          >
            <span aria-hidden="true">{sidebarCollapsed ? "»" : "«"}</span>
          </button>
        {/snippet}
      </Tooltip>
    </div>
    <nav aria-label="Main menu">
      {#each tabs as tab}
        {#if sidebarCollapsed}
          <Tooltip text={tab.label} align="start">
            {#snippet children(id)}
              <button
                class={{ active: activeTab === tab.id }}
                aria-label={tab.label}
                aria-describedby={id}
                aria-current={activeTab === tab.id ? "page" : undefined}
                onclick={() => navigate(tab.id)}
              >
                <span class="nav-icon" aria-hidden="true"><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" stroke-linecap="round"><path d={tab.icon}/></svg></span>
              </button>
            {/snippet}
          </Tooltip>
        {:else}
          <button
            class={{ active: activeTab === tab.id }}
            aria-current={activeTab === tab.id ? "page" : undefined}
            onclick={() => navigate(tab.id)}
          >
            <span class="nav-icon" aria-hidden="true"><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linejoin="round" stroke-linecap="round"><path d={tab.icon}/></svg></span><span>{tab.label}</span>
          </button>
        {/if}
      {/each}
    </nav>
  </aside>

  <main class="workspace">
    <header class="topbar">
      <h1>{headings[activeTab]}</h1>
      <div class="top-actions">
        {#if activeTab === "overview" || activeTab === "settings"}
          <span class={["status-chip", {
            online: connState === "connected",
            warning: connState === "syncing" || connState === "stale" || connState === "waiting_peers" || connState === "offline"
          }]} role="status">
            <i></i>{effectiveRole === "wallet" && !status ? "Wallet mode" : connectionLabels[connState]}
          </span>
        {/if}
        <button class="action subtle" type="button" onclick={refreshScreen}>Refresh</button>
      </div>
    </header>

    {#if bootstrapError}
      <div class="message" role="status">
        <strong>Automatic startup</strong><span>{bootstrapError}</span>
        <button class="text-button" type="button" onclick={() => void autoBootstrap()}>Retry</button>
      </div>
    {/if}

    {#if statusError && activeTab === "overview"}
      <div class="message" role="status"><strong>Node connection</strong><span>{statusError}</span></div>
    {/if}

    {#key activeTab}
    <div class="page-content">
    {#if activeTab === "overview"}
      {#if connState === "waiting_peers"}
        <div class="notice sync-banner" role="status">
          <span><strong>Waiting for peers.</strong> No bootstrap peers configured. A node at genesis with no peers cannot report a completed sync.</span>
        </div>
      {:else if connState === "offline"}
        <div class="notice sync-banner" role="status">
          <span><strong>Offline.</strong> Configured peers: {status?.configured_peer_count ?? 0} currently unreachable. Retrying automatically.</span>
        </div>
      {:else if connState === "syncing" && status?.candidate_header_tip}
        <div class="notice sync-banner" role="status">
          <span><strong>Syncing:</strong> {status.active_tip.height} / {status.candidate_header_tip.height} blocks ({syncProgressPct}%)</span>
          <div class="sync-bar"><i style:width={syncProgressPct + "%"}></i></div>
        </div>
      {/if}

      <section class="account-strip" aria-label="Current wallet">
        <div>
          <span class="overline">{activeAccount?.label ?? "Wallet"} · Spendable</span>
          <p>{balance ? displaySpendable : balanceLoading ? "…" : "—"} <small>UPOW</small></p>
          {#if balance}
            <span>{balanceStale || connState !== "connected" ? "Last known" : "Verified"} · Block #{balance.tip_height}</span>
          {:else}
            <span>{walletAddr ? "Waiting for balance data" : "Create or restore a wallet to get started"}</span>
          {/if}
        </div>
        <div class="shortcuts">
          <button class="action primary" onclick={() => navigate("wallet")}>{walletAddr ? "Open wallet" : "Set up wallet"}</button>
          {#if walletAddr}
            <button class="action" onclick={() => void copyValue(walletAddr)}>Copy address</button>
            <button class="action" onclick={() => navigate("activity")}>History</button>
          {/if}
        </div>
      </section>
      <section class="hero">
        <div class="hero-main">
          <span class="overline">{connState === "connected" ? "VERIFIED CHAIN" : effectiveRole === "wallet" && !status ? "WALLET MODE" : connectionLabels[connState].toUpperCase()}</span>
          <p class="hero-value">{status ? displayTipHeight : "—"}</p>
          <h2>Block height</h2>
          {#if status}
            <Tooltip text="Copy full block ID" align="start">
              {#snippet children(id)}
                <button class="copy-value hero-id" type="button" aria-describedby={id}
                  data-copy-value={status?.active_tip.id} data-copy-label="Copy block ID" data-open-block
                  onclick={() => { if (status) void copyValue(status.active_tip.id); }}>
                  {status ? shortId(status.active_tip.id) : "—"} <span class="copy-glyph" aria-hidden="true"></span>
                </button>
              {/snippet}
            </Tooltip>
          {:else}
            <button class="action hero-action" onclick={() => effectiveRole === "wallet" ? navigate("settings") : void autoBootstrap()} disabled={bootstrapping}>
              {bootstrapping ? "Connecting…" : effectiveRole === "wallet" ? "Choose a node" : "Start local node"}
            </button>
          {/if}
        </div>
        <div class="hero-chart">
          <div class="section-head"><h2>Block activity</h2><span>Local samples</span></div>
          <div class="chart" role="img" aria-label={heightDeltas.length ? "Block height change between local samples" : "No local chain data yet"}>
            {#if heightDeltas.length}
              {#each heightDeltas as delta}
                <i class={{ negative: delta < 0, flat: delta === 0 }} style:--bar={Math.max(4, 100 * Math.abs(delta) / activityPeak) + "%"} title={(delta > 0 ? "+" : "") + delta + " block"}></i>
              {/each}
            {:else}
              <span>Waiting for block samples</span>
            {/if}
          </div>
          <div class="chart-legend"><span><i></i> Height increased</span><span><i></i> Height decreased</span></div>
        </div>
      </section>

      <div class="metrics">
        <div class="metric"><span class="metric-icon" aria-hidden="true">◎</span><span>Peers</span><strong>{status?.peer_count ?? "—"}</strong></div>
        <div class="metric"><span class="metric-icon" aria-hidden="true">≋</span><span>Pending transactions</span><strong>{status?.mempool_tx_count ?? "—"}</strong></div>
        <div class="metric"><span class="metric-icon" aria-hidden="true">ϟ</span><span>Miner hash rate</span><strong>{miner ? miner.hashes_per_sec.toFixed(1) : "—"} <small>H/s</small></strong></div>
      </div>

      <div class="detail-grid">
        <section class="panel">
          <div class="section-head"><h2>Node details</h2><button class="text-button" onclick={() => navigate("chain")}>Explore chain <span aria-hidden="true">↗</span></button></div>
          <dl class="facts">
            <div><dt>Candidate header height</dt><dd>{status?.candidate_header_tip?.height ?? "—"}</dd></div>
            <div><dt>Validation origin</dt><dd>{status?.validation_origin ?? "—"}</dd></div>
            <div><dt>Storage mode</dt><dd>{status ? (status.archive_enabled ? "Archive" : "Pruned") : "—"}</dd></div>
            <div><dt>Managed process</dt><dd>{bootstrapInfo?.node_pid ? `PID ${bootstrapInfo.node_pid} (${bootstrapInfo.mode === "reattached" ? "reconnected" : "started"})` : effectiveRole === "wallet" ? "Wallet" : "External connection"}</dd></div>
          </dl>
        </section>
        <section class="panel">
          <div class="section-head"><h2>Mining session</h2><button class="text-button" onclick={() => navigate("miner")}>Manage <span aria-hidden="true">↗</span></button></div>
          <dl class="facts">
            <div><dt>Status</dt><dd>{minerLabel}</dd></div>
            <div><dt>Found / accepted</dt><dd>{miner ? `${miner.found_blocks} / ${miner.accepted_blocks}` : "—"}</dd></div>
            <div><dt>Total attempts</dt><dd>{miner?.attempts_total ?? "—"}</dd></div>
            <div><dt>Workspace</dt><dd>{miner ? miner.scratch_count_total + " × 128 MiB" : "—"}</dd></div>
          </dl>
        </section>
      </div>
    {:else if activeTab === "chain"}
      {#if storageError}<div class="message" role="status"><strong>Storage</strong><span>{storageError}</span></div>{/if}
      {#if chainErr}<div class="message" role="status"><strong>Chain query</strong><span>{chainErr}</span></div>{/if}
      {#if !status}
        <div class="notice sync-banner" role="status">
          <span><strong>Local node disconnected.</strong> To view the chain, blocks and mempool, open <button class="text-button" type="button" onclick={() => navigate("settings")}>Settings</button> and select a node profile.</span>
        </div>
      {/if}

      <div class="metrics">
        <div class="metric"><span>Active height</span><strong>{status ? displayTipHeight : "—"}</strong></div>
        <div class="metric"><span>UTXO</span><strong>{storage?.utxo_count ?? "—"}</strong></div>
        <div class="metric"><span>Retained / pruned</span><strong>{storage ? `${storage.block_count} / ${storage.pruned_block_count}` : "—"}</strong></div>
      </div>

      {#if status && !status.archive_enabled && Number(status.pruned_below_height) > 0}
        <div class="notice sync-banner" role="status">
          <span><strong>Pruned range:</strong> #{status.pruned_below_height} and earlier bodies have been removed. Headers and the active UTXO set remain verified.</span>
        </div>
      {/if}

      <ChainCharts
        blocks={recentBlocks?.items ?? []}
        mempoolTotal={mempoolPage ? mempoolPage.total : null}
        mempoolAvailable={Boolean(status) && !mempoolError}
        {heightSamples}
        sourceLabel={status ? (status.archive_enabled ? "Local archive node" : "Local pruned node") : "Disconnected"}
      />

      <div class="subtabs" role="tablist" aria-label="Chain views">
        <button role="tab" aria-selected={chainSubTab === "blocks"} class={{ active: chainSubTab === "blocks" }} onclick={() => { chainSubTab = "blocks"; if (!recentBlocks) void loadRecentBlocks(); }}>Blocks</button>
        <button role="tab" aria-selected={chainSubTab === "txs"} class={{ active: chainSubTab === "txs" }} onclick={() => { chainSubTab = "txs"; }}>Transactions</button>
        <button role="tab" aria-selected={chainSubTab === "mempool"} class={{ active: chainSubTab === "mempool" }} onclick={() => { chainSubTab = "mempool"; void loadMempoolTxs(0); }}>Mempool</button>
      </div>

      {#if chainSubTab === "blocks"}
        <section class="panel" style="margin-bottom: 13px">
          <div class="section-head">
            <h2>Recent blocks (local IPC)</h2>
            <button class="text-button" type="button" onclick={() => void loadRecentBlocks()}>Refresh</button>
          </div>
          {#if recentBlocksError}<p class="support" role="status">{recentBlocksError}</p>{/if}
          {#if recentBlocks && recentBlocks.items.length > 0}
            <div class="chain-table-wrap">
              <table class="chain-table">
                <thead>
                  <tr><th>Height</th><th>Block ID</th><th>Time (UTC)</th><th>Transaction</th><th>Reward / fee / burn</th><th>Miner</th><th></th></tr>
                </thead>
                <tbody>
                  {#each recentBlocks.items as b (b.block_id)}
                    <tr>
                      <td><strong>#{b.height}</strong></td>
                      <td><code>{shortId(b.block_id)}</code></td>
                      <td>{new Date(b.timestamp * 1000).toISOString().slice(11, 19)}</td>
                      <td>{b.tx_count}</td>
                      <td>{formatAtomicUpow(b.reward_atomic)} / {formatAtomicUpow(b.total_fees_atomic)} / {formatAtomicUpow(b.total_burn_atomic)}</td>
                      <td><code>{b.miner_address ? shortId(b.miner_address) : "—"}</code></td>
                      <td><button class="text-button" type="button" onclick={() => void openBlockDetail(b.block_id)}>Inspect</button></td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {:else if recentBlocksLoading}
            <p class="support">Loading blocks…</p>
          {:else}
            <p class="support">No blocks available or node disconnected.</p>
          {/if}
        </section>

        {#if blockDetailError}<div class="message" role="status"><strong>Block details</strong><span>{blockDetailError}</span></div>{/if}
        {#if selectedBlockDetail}
          <section class="panel" style="margin-bottom: 13px">
            <div class="section-head">
              <h2>Block #{selectedBlockDetail.height} details</h2>
              <button class="text-button" type="button" onclick={() => (selectedBlockDetail = null)}>Close</button>
            </div>
            <p class="support">
              ID: <code>{shortId(selectedBlockDetail.block_id)}</code> · {selectedBlockDetail.raw_bytes} B · {selectedBlockDetail.tx_count} transactions · Fee: {formatAtomicUpow(selectedBlockDetail.total_fees_atomic)} UPOW · Burn: {formatAtomicUpow(selectedBlockDetail.total_burn_atomic)} UPOW
              {#if selectedBlockDetail.pruned} · <strong>Pruned (body unavailable)</strong>{/if}
            </p>
            <div class="tx-list">
              {#each selectedBlockDetail.transactions as tx (tx.txid)}
                <div class="tx-item">
                  <div class="tx-item-head">
                    <strong>{tx.is_coinbase ? "Coinbase (block reward)" : "Transfer"}</strong>
                    <span>{formatAtomicUpow(tx.total_output_atomic)} UPOW</span>
                  </div>
                  <div class="support">
                    <code>{shortId(tx.txid)}</code> · {tx.input_count} inputs / {tx.output_count} outputs · Fee {formatAtomicUpow(tx.fee_atomic)} · Burn {formatAtomicUpow(tx.burn_atomic)} UPOW
                  </div>
                  {#if tx.sender_addresses.length || tx.recipient_addresses.length}
                    <div class="support">
                      {#if tx.sender_addresses.length}From: {tx.sender_addresses.slice(0, 2).map(shortId).join(", ")}{/if}
                      {#if tx.recipient_addresses.length} · To: {tx.recipient_addresses.slice(0, 2).map(shortId).join(", ")}{/if}
                    </div>
                  {/if}
                </div>
              {/each}
            </div>
          </section>
        {/if}

        <div class="detail-grid">
          <section class="panel">
            <h2>Header / block search</h2>
            <form class="stack" onsubmit={(event) => { event.preventDefault(); void lookupHeader(); }}>
              <label>Block height or header ID<input bind:value={headerQuery} placeholder="0 or 96 hex digits" required /></label>
              <button class="action subtle">Fetch header</button>
            </form>
            {#if headerResult}
              <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
              <pre role="region" tabindex="0" aria-label="Header details" data-copy-value={JSON.stringify(headerResult, null, 2)} data-copy-label="Copy header details">{JSON.stringify(headerResult, null, 2)}</pre>
            {/if}
            <form class="stack" onsubmit={(event) => { event.preventDefault(); void openBlockDetail(blockQuery.trim()); }}>
              <label>Block ID<input bind:value={blockQuery} placeholder="96 hex characters" required /></label>
              <button class="action subtle">View block details</button>
            </form>
          </section>
          <section class="panel">
            <h2>SQLite storage</h2>
            <dl class="facts">
              <div><dt>Database</dt><dd>{storage ? storage.db_file_bytes + " B" : "—"}</dd></div>
              <div><dt>WAL / SHM</dt><dd>{storage ? `${storage.wal_file_bytes} B / ${storage.shm_file_bytes} B` : "—"}</dd></div>
              <div><dt>Block download spool</dt><dd>{storage ? storage.spool_bytes + " B" : "—"}</dd></div>
              <div><dt>Free page capacity</dt><dd>{storage ? storage.reusable_bytes + " B" : "—"}</dd></div>
              <div><dt>Address index</dt><dd>{storage ? (storage.owner_index_enabled ? "Enabled" : "Off") : "—"}</dd></div>
              <div><dt>State version</dt><dd>{storage?.state_version ?? "—"}</dd></div>
            </dl>
          </section>
        </div>
      {:else if chainSubTab === "txs"}
        <section class="panel">
          <h2>TxID search</h2>
          <p class="support">Query first confirmation and depth directly from the node, even when Explorer is offline.</p>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void searchTxById(); }}>
            <label>Transaction ID (TxID)<input bind:value={txSearchQuery} placeholder="96-character hex TxID" required /></label>
            <button class="action primary">Find transaction</button>
          </form>
          {#if txSearchError}<div class="message" role="status" style="margin-top: 10px"><span>{txSearchError}</span></div>{/if}
          {#if txSearchResult}
            <div class="tx-item" style="margin-top: 10px">
              <div class="tx-item-head">
                <strong>{txStatusLabels[txSearchResult.status] ?? txSearchResult.status}</strong>
                <span>{txSearchResult.confirmations === 0 ? "0 confirmations" : `${txSearchResult.confirmations} confirmations`}</span>
              </div>
              <p class="support">
                TxID: <code>{shortId(txSearchResult.txid)}</code>
                {#if txSearchResult.block_height !== null} · First confirmation: #{txSearchResult.block_height}{/if}
                · Tip: #{txSearchResult.tip_height}
              </p>
              <p class="support">{txSearchResult.message}</p>
              {#if txSearchResult.block_id}
                <button class="text-button" type="button" onclick={() => { if (txSearchResult?.block_id) void openBlockDetail(txSearchResult.block_id); }}>View block ↗</button>
              {/if}
            </div>
          {/if}
        </section>
      {:else}
        <section class="panel">
          <div class="section-head">
            <h2>Mempool (0 confirmations)</h2>
            <button class="text-button" type="button" onclick={() => void loadMempoolTxs(0)}>Refresh</button>
          </div>
          <p class="support">
            Source node: <strong>{apiAddr || "disconnected"}</strong> · Mempool entries are pending (<strong>0 confirmations</strong>). The first confirmation occurs when the chain accepts a block containing the transaction.
          </p>
          {#if mempoolError}
            <div class="message" role="status"><strong>Data unavailable</strong><span>{mempoolError}  (mempool state unknown)</span></div>
          {:else if mempoolLoading && !mempoolPage}
            <p class="support">Loading mempool…</p>
          {:else if mempoolPage && mempoolPage.items.length === 0}
            <div class="notice" role="status">Mempool empty (0 pending transactions).</div>
          {:else if mempoolPage}
            <div class="chain-table-wrap">
              <table class="chain-table">
                <thead>
                  <tr><th>TxID</th><th>Status</th><th>Size</th><th>Fee</th><th>Burn</th><th>Fee/B</th><th>Inputs / outputs</th></tr>
                </thead>
                <tbody>
                  {#each mempoolPage.items as t (t.txid)}
                    <tr>
                      <td><button class="text-button" type="button" onclick={() => void copyValue(t.txid)}><code>{shortId(t.txid)}</code></button></td>
                      <td><span class="badge-zero-conf">0 confirmations · mempool</span></td>
                      <td>{t.raw_bytes} B</td>
                      <td>{formatAtomicUpow(t.fee_atomic)} UPOW</td>
                      <td>{formatAtomicUpow(t.burn_atomic)} UPOW</td>
                      <td>{t.fee_per_byte.toFixed(1)}</td>
                      <td>{t.input_count} / {t.output_count}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {:else}
            <p class="support">Mempool unavailable (node disconnected).</p>
          {/if}
        </section>
      {/if}
    {:else if activeTab === "miner"}
      {#if minerError}<div class="message" role="status"><strong>Miner connection</strong><span>{minerError}</span></div>{/if}
      {#if minerActionMsg}<div class="notice" role="status">{minerActionMsg}</div>{/if}
      <div class="metrics">
        <div class="metric"><span>Session</span><strong>{minerLabel}</strong></div>
        <div class="metric"><span>Session hash rate</span><strong>{miner ? miner.hashes_per_sec.toFixed(1) : "—"} <small>H/s</small></strong></div>
        <div class="metric"><span>Attempts</span><strong>{miner?.attempts_total ?? "—"}</strong></div>
      </div>
      <div class="detail-grid">
        <section class="panel">
          <h2>Solo mining</h2>
          <p class="support">The node connects automatically. Mining starts only with your approval.</p>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void minerAction("start"); }}>
            <label>Reward address (defaults to local wallet)<input bind:value={payoutAddr} placeholder="ut21…" required /></label>
            <div class="field-grid">
              <label>Workspace mode<select bind:value={miningMode}><option value="multi_scratch">Multi-core · Auto (N × 128 MiB)</option><option value="two_scratch">Single-core local · 2 × 128 MiB</option><option value="single_scratch">Shared low-mem · 1 × 128 MiB</option></select></label>
              <label>Miner power<select bind:value={cpuDutyPct}><option value={25}>Quiet · 25%</option><option value={50}>Balanced · 50%</option><option value={85}>High · 85%</option><option value={100}>Max · 100%</option></select></label>
            </div>
            {#if miningMode === "multi_scratch"}
              <label>CPU threads<select bind:value={miningThreads}><option value={0}>Auto (CPU and memory, max 16)</option><option value={2}>2 threads · 256 MiB</option><option value={4}>4 threads · 512 MiB</option><option value={6}>6 threads · 768 MiB</option><option value={8}>8 threads · 1 GiB</option><option value={12}>12 threads · 1.5 GiB</option><option value={16}>16 threads · 2 GiB</option></select></label>
            {/if}
            <div class="form-actions">
              <button class="action primary" disabled={minerActionPending}>Start</button>
              <button class="action subtle" type="button" disabled={minerActionPending} onclick={() => minerAction("pause")}>Pause</button>
              <button class="action subtle" type="button" disabled={minerActionPending} onclick={() => minerAction("resume")}>Resume</button>
              <button class="action danger" type="button" disabled={minerActionPending} onclick={() => minerAction("stop")}>Stop</button>
            </div>
          </form>
          <p class="support">The node and active miner continue running after you close this window. The initial testnet reward is <strong>1,000 UPOW</strong> and requires <strong>100 blocks</strong> to mature. Time without a block is normal and earns no balance.</p>
        </section>
        <section class="panel">
          <h2>Solo results and resources</h2>
          <dl class="facts">
            <div><dt>Blocks found</dt><dd>{miner?.found_blocks ?? "—"}</dd></div>
            <div><dt>Blocks accepted</dt><dd>{miner?.accepted_blocks ?? "—"}</dd></div>
            <div><dt>Estimated network hash rate</dt><dd>In Explorer (separate series)</dd></div>
            <div><dt>Immature rewards</dt><dd>{balance ? formatAtomicUpow(balance.immature_coinbase_atomic) + " UPOW" : "Refresh from wallet"}</dd></div>
            <div><dt>Spendable rewards</dt><dd>{balance ? formatAtomicUpow(balance.mature_spendable_atomic) + " UPOW" : "Refresh from wallet"}</dd></div>
            <div><dt>Invalid candidates / expired jobs</dt><dd>{miner ? miner.rejected_candidates + " / " + miner.stale_jobs : "—"}</dd></div>
            <div><dt>Pause reason</dt><dd>{miner?.pause_reason ?? "—"}</dd></div>
            <div><dt>Active threads / scratches</dt><dd>{miner ? (miner.worker_threads ?? (miner.scratch_count_miner || 1)) + " / " + miner.scratch_count_miner : "—"}</dd></div>
            <div><dt>Validation queue</dt><dd>{miner?.pow_queue_depth ?? "—"}</dd></div>
            <div><dt>Temperature / power</dt><dd>{miner ? (miner.thermal_status === "unavailable" && miner.power_source === "unavailable" ? "No measurement" : miner.thermal_status + " / " + miner.power_source) : "—"}</dd></div>
          </dl>
        </section>
      </div>
    {:else if activeTab === "activity"}
      <section class="panel">
        <div class="section-head">
          <h2>Confirmed transactions</h2>
          <button class="text-button" type="button" onclick={() => void loadActivity(activityOffset)}>Refresh</button>
        </div>
        <div class="field-grid">
          <label>Account <select value={activeAccountId} disabled={walletSetupBusy} onchange={(event) => void selectAccount(event.currentTarget.value)}>
            {#each walletAccounts as account}<option value={account.id}>{account.label}</option>{/each}
          </select></label>
          <label>Transaction type <select value={activityDirection} onchange={(event) => { activityDirection = event.currentTarget.value as Direction; void loadActivity(0); }}>
            <option value="all">All</option><option value="incoming">Received</option>
            <option value="outgoing">Sent</option><option value="reward">Block rewards</option>
          </select></label>
        </div>
        {#if activityError}<p class="support" role="status">{activityError}{activity ? " Showing the last verified page." : " Balance and transfer preparation still use the connected node."}</p>{/if}
        {#if !walletAddr}<p class="support">Create or select an account to see transaction history.</p>
        {:else if activity}
          <p class="support">
            {activity.source === "node_verified" ? "Connected node (verified)" : "Local archive (verified against node)"}
            · Block #{activity.tip_height}{activity.history_complete ? "" : ` · Pruned / partial history${activity.history_from_height ? ` (#${activity.history_from_height} onward)` : ""}`}
          </p>
          <div class="tx-list">
            {#each activity.activity as item (item.txid)}
              <div class="tx-item">
                <div class="tx-item-head">
                  <strong>{item.kind === "incoming" ? "Received" : item.kind === "outgoing" ? "Sent" : "Block reward"}</strong>
                  <span>{formatAtomicUpow(item.net_atomic)} UPOW</span>
                </div>
                <div class="support">
                  Net balance change · First confirmation #{item.height} · {item.confirmations} confirmations{#if item.fee_atomic !== undefined} · Fee {formatAtomicUpow(item.fee_atomic)} UPOW{/if}{#if item.burn_atomic && BigInt(item.burn_atomic) > 0n} · Burn {formatAtomicUpow(item.burn_atomic)} UPOW{/if}
                </div>
                <div class="form-actions">
                  <button class="text-button" type="button" onclick={() => void copyValue(item.txid)} title="Copy TxID">{shortId(item.txid)}</button>
                  <button class="text-button" type="button" onclick={() => openActivityBlock(item.block_id)}>Block details ↗</button>
                </div>
              </div>
            {:else}<p class="support">No transactions match this filter on the active chain.</p>{/each}
          </div>
          <div class="form-actions">
            {#if activityOffset > 0}<button type="button" class="text-button" onclick={() => void loadActivity(Math.max(0, activityOffset - 50))}>Previous page</button>{/if}
            {#if activity.next_offset !== null}
              <button type="button" class="text-button" onclick={() => { if (activity?.next_offset != null) void loadActivity(activity.next_offset); }}>Next page</button>
            {/if}
          </div>
        {:else if activityLoading}<p class="support">Reading active chain history…</p>{/if}
      </section>
      {#if pendingTransfers.length > 0 && (connState === "connected" || connState === "syncing")}
        <section class="panel">
          <h2>Pending submissions</h2>
          <div class="tx-list">
            {#each pendingTransfers as item (item.txid)}
              <div class="tx-item">
                <div class="tx-item-head"><strong>{txStatusLabels[item.status]}</strong><span>{formatAtomicUpow(item.amountAtomic)} UPOW</span></div>
                <p class="support">Recipient {shortId(item.recipient)} · Fee {formatAtomicUpow(item.feeAtomic)} · Burn {formatAtomicUpow(item.burnAtomic)} UPOW</p>
                <button class="text-button" type="button" onclick={() => void copyValue(item.txid)}>{shortId(item.txid)}</button>
              </div>
            {/each}
          </div>
        </section>
      {/if}
      {#if archivedBranchTransfers.length > 0}
        <details class="panel advanced-details">
          <summary>Earlier network / other branch records ({archivedBranchTransfers.length} · preserved separately from active history)</summary>
          <div class="tx-list" style="margin-top: 8px">
            {#each archivedBranchTransfers as item (item.txid)}
              <div class="tx-item">
                <div class="tx-item-head"><strong>Other branch record</strong><span>{formatAtomicUpow(item.amountAtomic)} UPOW</span></div>
                <p class="support">{item.message}</p>
                <button class="text-button" type="button" onclick={() => void copyValue(item.txid)}>{shortId(item.txid)}</button>
              </div>
            {/each}
          </div>
        </details>
      {/if}
    {:else if activeTab === "wallet"}
      {#if walletErr}<div class="message" role="status"><strong>Wallet</strong><span>{walletErr}</span></div>{/if}
      {#if walletNotice}<div class="notice" role="status">{walletNotice}</div>{/if}

      {#if localWallet?.needs_passphrase_setup}
        <section class="panel" style="margin-bottom: 13px">
          <h2>First wallet setup (one-time encryption)</h2>
          <p class="support">Secure OS storage unavailable. Create an encrypted wallet while the network syncs in the background.</p>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void createWalletWithPass(); }}>
            <label>Wallet password (8+ characters)<input type="password" bind:value={setupPassphrase} minlength="8" required /></label>
            <button class="action primary" disabled={walletSetupBusy}>{walletSetupBusy ? "Creating…" : "Create local wallet"}</button>
          </form>
        </section>
      {/if}

      <section class="panel" style="margin-bottom: 13px">
        <div class="section-head">
          <h2>Accounts ({walletAccounts.length})</h2>
          <button class="action subtle" type="button" onclick={() => (showNewAccountForm = !showNewAccountForm)}>
            {showNewAccountForm ? "Cancel" : "+ New address"}
          </button>
        </div>
        {#if showNewAccountForm}
          <form class="stack" style="margin-bottom: 10px" onsubmit={(event) => { event.preventDefault(); void createNewAccount(); }}>
            <div class="field-grid">
              <label>Account name<input bind:value={newAccountLabel} placeholder="e.g. Test account" required /></label>
              <label>Password (blank for secure OS storage)<input type="password" bind:value={newAccountPass} /></label>
            </div>
            <button class="action primary" disabled={walletSetupBusy}>Create independent encrypted account</button>
          </form>
        {/if}
        {#if walletAccounts.length > 0}
          <div class="tx-list">
            {#each walletAccounts as acct}
              <div class="tx-item" style={acct.id === activeAccountId ? "border-color: var(--accent, #2563eb);" : ""}>
                <div class="tx-item-head">
                  {#if editingAccountId === acct.id}
                    <input bind:value={editingLabel} style="max-width: 180px" />
                    <button class="text-button" type="button" disabled={walletSetupBusy} onclick={() => void saveAccountLabel(acct.id)}>Save</button>
                  {:else}
                    <button class="text-button" type="button" disabled={walletSetupBusy} onclick={() => void selectAccount(acct.id)}>
                      <strong>{acct.label}</strong> {acct.id === activeAccountId ? "· Active" : ""}
                    </button>
                    <button class="text-button" type="button" onclick={() => { editingAccountId = acct.id; editingLabel = acct.label; }}>Rename</button>
                  {/if}
                </div>
                <div class="support" style="margin: 0; display: flex; gap: 8px; align-items: center;">
                  <span>{shortId(acct.address)}</span>
                  <button class="text-button" type="button" onclick={() => void copyValue(acct.address)}>Copy</button>
                </div>
              </div>
            {/each}
          </div>
        {/if}
      </section>

      <div class="wallet-card-grid">
        <section class="panel wallet-balance" style="margin-bottom: 0; grid-template-columns: 1fr;">
          <div>
            <span class="overline">RECEIVE · {activeAccount?.label?.toUpperCase() ?? "WALLET"}{balanceStale ? " · STALE" : ""}</span>
            <p class="wallet-amount">{balance ? displaySpendable : balanceLoading ? "…" : "—"} <small>UPOW</small></p>
            {#if balance}
              <p class="support">Total {formatAtomicUpow(balance.total_confirmed_atomic)} · Immature {formatAtomicUpow(balance.immature_coinbase_atomic)} · {balance.utxo_count} UTXO</p>
              <p class="support">Locally verified balance · Block #{balance.tip_height}{connState !== "connected" ? " · Network view may be behind" : ""}</p>
            {/if}
            {#if balanceError}<p class="support" role="status">{balanceError}</p>{/if}
            <button class="text-button" type="button" onclick={() => navigate("activity")}>Transaction history ↗</button>
            {#if receiveQr}
              <div style="background: #fff; display: inline-block; padding: 6px; border-radius: 6px; margin: 6px 0;">
                <svg width="112" height="112" viewBox={`0 0 ${receiveQr.size} ${receiveQr.size}`} shape-rendering="crispEdges" role="img" aria-label="Receiving address QR code">
                  <path d={receiveQr.path} fill="#111827" />
                </svg>
              </div>
            {/if}
            {#if walletAddr}
              <Tooltip text="Copy testnet receiving address" align="start">
                {#snippet children(id)}
                  <button class="copy-value" type="button" aria-describedby={id}
                    data-copy-value={walletAddr} data-copy-label="Copy wallet address"
                    onclick={() => void copyValue(walletAddr)}>
                    {shortId(walletAddr)} <span class="copy-glyph" aria-hidden="true"></span>
                  </button>
                {/snippet}
              </Tooltip>
            {/if}
          </div>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void loadBalance(); }}>
            <label>testnet address<input bind:value={walletAddr} placeholder="ut21…" required /></label>
            <button class="action subtle">Refresh balance</button>
          </form>
          <details class="advanced-details">
            <summary>Backup and import</summary>
            <form class="stack" onsubmit={(event) => { event.preventDefault(); void backupWallet(); }}>
              <label>Backup destination<input bind:value={backupOutPath} placeholder="wallet.backup.json" required /></label>
              <button class="action subtle">Create encrypted backup</button>
            </form>
            <form class="stack" onsubmit={(event) => { event.preventDefault(); void importWallet(); }}>
              <label>Keystore file path<input bind:value={importSrcPath} placeholder="existing.wallet.json" required /></label>
              <label>Account label<input bind:value={importLabel} placeholder="Imported" /></label>
              <label>Keystore password<input type="password" bind:value={importPassphrase} required /></label>
              <button class="action subtle">Import existing wallet</button>
            </form>
          </details>
        </section>

        <section class="panel">
          <h2>Send</h2>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void makePlan(); }}>
            <label>Recipient address<input bind:value={recipientAddr} placeholder="ut21…" required /></label>
            <div class="field-grid">
              <label>Amount (UPOW)<input bind:value={sendAmount} inputmode="decimal" required /></label>
              <label>Suggested transaction fee (UPOW)<input bind:value={feeAmount} inputmode="decimal" required /></label>
            </div>
            {#if feeEstimate}
              <p class="support" style="margin-top: 0">
                Fee source: <strong>{feeEstimate.source === "node_mempool_policy" ? "Node mempool policy" : "testnet default"}</strong> ({feeEstimate.fee_atomic} atomic units, estimated {feeEstimate.estimated_tx_bytes} B). The miner receives this fee. Inclusion is not guaranteed.
              </p>
            {/if}

            <details class="advanced-details" bind:open={advancedBurnOpen}>
              <summary>Advanced: Protocol burn (optional, default 0)</summary>
              <div class="stack">
                <p class="support" style="margin: 0">Burning permanently removes the specified amount from circulation and creates no spendable output.</p>
                <label class="checkbox-row">
                  <input type="checkbox" bind:checked={burnConfirmed} />
                  <span>I understand that burning is irreversible</span>
                </label>
                {#if burnConfirmed}
                  <label>Burn amount (UPOW)<input bind:value={burnAmount} inputmode="decimal" /></label>
                {/if}
              </div>
            </details>

            <div class="total-line">
              <span>Total debit (amount + fee + burn)</span>
              <strong>{totalOutflowAtomic !== null ? `${formatAtomicUpow(totalOutflowAtomic)} UPOW` : "Invalid amount"}</strong>
            </div>

            <button class="action primary">Preview transfer</button>
          </form>

          {#if preview}
            <div class="notice" role="status">
              <div><strong>Preview:</strong> {formatAtomicUpow(preview.send_amount_atomic)} UPOW → {shortId(preview.recipient_address)}</div>
              <div>Fee: {formatAtomicUpow(preview.fee_atomic)} UPOW · Burn: {formatAtomicUpow(preview.burn_atomic)} UPOW · Change: {formatAtomicUpow(preview.change_amount_atomic)} UPOW ({preview.input_count} inputs)</div>
              {#if BigInt(preview.burn_atomic) > 0n}
                <div style="margin-top: 6px"><span class="burn-badge">Protocol burn · {formatAtomicUpow(preview.burn_atomic)} UPOW</span></div>
              {/if}
              {#if localWallet?.exists}
                <div class="stack" style="margin-top: 8px">
                  {#if !localWallet.auto_unlocked}
                    <label>Wallet password<input type="password" bind:value={signPassphrase} required /></label>
                  {/if}
                  <button class="action primary" type="button" disabled={submitting} onclick={() => void confirmAndSendLocal()}>
                    {submitting ? "Signing and sending…" : "Confirm, sign and send"}
                  </button>
                </div>
              {/if}
            </div>
          {/if}

          {#if submitResult}
            <div class="notice" role="status">
              {submitResult.message}
              {#if submitResult.txid}
                <Tooltip text="Copy full transaction ID" align="start">
                  {#snippet children(id)}
                    <button class="copy-value" type="button" aria-describedby={id}
                      data-copy-value={submitResult?.txid} data-copy-label="Copy transaction ID"
                      onclick={() => { if (submitResult?.txid) void copyValue(submitResult.txid); }}>
                      {submitResult?.txid ? shortId(submitResult.txid) : "—"} <span class="copy-glyph" aria-hidden="true"></span>
                    </button>
                  {/snippet}
                </Tooltip>
              {/if}
            </div>
          {/if}
        </section>
      </div>

      <div class="detail-grid">
        <section class="panel">
          <h2>Portable backup and recovery (UPOW-REC-v1)</h2>
          <p class="support">Transfer the same ML-DSA-44 key and <code>ut21</code> address between Windows and Android. Recovery requires the backup file or code <strong>and</strong> the backup password. Keep both safe. Recovery works independently of DPAPI and Android Keystore.</p>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void exportPortableBackup(); }}>
            {#if !localWallet?.auto_unlocked}
              <label>Current account password<input type="password" bind:value={recBackupCurrentPass} required /></label>
            {/if}
            <label>New backup password (8+ characters)<input type="password" bind:value={recBackupNewPass} minlength="8" required /></label>
            <button class="action subtle" disabled={recBusy || !activeAccountId}>Back up wallet</button>
          </form>
          {#if recExportResult}
            <div class="notice" role="status">
              <div><strong>{recExportResult.label}</strong> · <code>{shortId(recExportResult.address)}</code></div>
              <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
              <pre role="region" tabindex="0" aria-label="UPOW-REC-v1 recovery code">{recExportResult.recovery_code}</pre>
              <div class="form-actions">
                <button class="action subtle" type="button" onclick={() => { if (recExportResult) void copyValue(recExportResult.recovery_code); }}>Copy code</button>
                <button class="action subtle" type="button" onclick={() => { if (recExportResult) downloadBackupJson(recExportResult); }}>Download .wallet.json</button>
              </div>
            </div>
          {/if}
          <form class="stack" style="margin-top: 14px" onsubmit={(event) => { event.preventDefault(); void importPortableRecovery(); }}>
            <label>Choose encrypted backup file<input type="file" accept=".json,application/json" onchange={loadPortableBackupFile} /></label>
            <label>Recovery code (UPOW-REC-v1:…) or .wallet.json<textarea bind:value={recImportPayload} rows="3" placeholder="UPOW-REC-v1:..." required></textarea></label>
            <div class="field-grid">
              <label>Backup / recovery password<input type="password" bind:value={recImportPass} required /></label>
              <label>Account label<input bind:value={recImportLabel} placeholder="Android backup" /></label>
            </div>
            <label>Local password (leave blank for secure OS storage)<input type="password" bind:value={recImportLocalPass} /></label>
            <button class="action primary" disabled={recBusy}>Import recovery code</button>
          </form>
        </section>

        <section class="panel">
          <h2>Offline signing and CLI (optional)</h2>
          <p class="support">Save the unsigned plan, sign it offline with the CLI, then submit the signed file here.</p>
          <form class="stack" onsubmit={(event) => { event.preventDefault(); void submitSigned(); }}>
            <label>Plan destination (used at preview)<input bind:value={planOutPath} placeholder="transfer.plan.json" /></label>
            <label>Signed transaction file<input bind:value={signedPath} placeholder="transfer.signed.json" required /></label>
            <button class="action subtle" disabled={submitting}>{submitting ? "Submitting…" : "Verify and submit"}</button>
          </form>
        </section>
      </div>

      <div class="detail-grid">
        <section class="panel">
          <h2>Multisig policy (m-of-n)</h2>
          <p class="support">Create a canonical sorted m-of-n policy descriptor from unique public addresses or 96-hex owner commitments. Each signer signs independently on their own device.</p>
          <form class="stack" onsubmit={(e) => { e.preventDefault(); void buildMsigDescriptor(); }}>
            <label>Required signatures (m)<input type="number" min="1" max="16" bind:value={msigThreshold} required /></label>
            <label>Participant addresses (comma or newline separated)<textarea rows="3" bind:value={msigMembersText} placeholder="ut21..., ut21..., ut21..." required></textarea></label>
            <button class="action subtle" type="submit">Create descriptor</button>
          </form>
          {#if msigDescriptorOut}<pre aria-label="Multisig descriptor">{msigDescriptorOut}</pre>{/if}
        </section>

        <section class="panel">
          <h2>Timelock policy (CLTV / CSV)</h2>
          <p class="support">Lock funds until an absolute block height or a relative block delay after confirmation. No demo balances or prefilled keys.</p>
          <form class="stack" onsubmit={(e) => { e.preventDefault(); void buildTimelockDescriptor(); }}>
            <label>Lock mode
              <select bind:value={tlMode}>
                <option value="absolute_height">Absolute block height (CLTV)</option>
                <option value="relative_blocks">Relative block delay (CSV)</option>
              </select>
            </label>
            <label>Block height / delay<input type="number" min="1" bind:value={tlBlocks} required /></label>
            <label>Beneficiary address (ut21…)<input bind:value={tlRecipient} placeholder="ut21…" required /></label>
            <button class="action subtle" type="submit">Create timelock</button>
          </form>
          {#if tlDescriptorOut}<pre aria-label="Timelock descriptor">{tlDescriptorOut}</pre>{/if}
        </section>
      </div>
    {:else if activeTab === "settings"}
      {#if roleError}<div class="message" role="status"><strong>Settings</strong><span>{roleError}</span></div>{/if}
      {#if roleNotice}<div class="notice" role="status" style="margin-bottom: 13px">{roleNotice}</div>{/if}

      <section class="panel" style="margin-bottom: 13px">
        <h2>Storage</h2>
        <p class="support">Your PC verifies every block and serves retained blocks to connected peers. Archive mode also stores the full history.</p>
        {#if effectiveRole === "wallet" || effectiveRole === "attached_pilot"}
          <p class="notice">Your current connection is preserved. Choose a storage mode for local verification.</p>
        {/if}
        <div class="role-grid">

          <button type="button" class={["role-card", { active: effectiveRole === "pruned_validator" }]} disabled={roleBusy} onclick={() => void selectRole("pruned_validator")}>
            <strong>Standard · Recommended</strong>
            <small>Verifies all blocks. Keeps current UTXOs, headers and the most recent 512 block bodies.</small>
          </button>
          <button type="button" class={["role-card", { active: effectiveRole === "archive_validator" }]} disabled={roleBusy} onclick={() => void selectRole("archive_validator")}>
            <strong>Full archive</strong>
            <small>Stores all historical block bodies. At 8 MiB per block and target spacing, allow about 2.2 TB per year.</small>
          </button>

        </div>

        <div class="stack" style="margin-top: 14px">
          <label class="checkbox-row">
            <input type="checkbox" checked={Boolean(connProfile?.miner_enabled_pref)} onchange={(e) => void updateRoleToggle("miner", e.currentTarget.checked)} />
            <span>Solo mining preference (manual start required)</span>
          </label>

        </div>

        <div class="form-actions" style="margin-top: 12px">
          <button class="action primary" type="button" disabled={roleBusy || effectiveRole === "wallet"} onclick={() => void autoBootstrap()}>
            Start / connect to node
          </button>
          <button class="action danger" type="button" disabled={roleBusy || effectiveRole === "attached_pilot" || !status} onclick={() => void stopManagedLocalNode()}>
            Stop managed node
          </button>
        </div>
        {#if effectiveRole === "attached_pilot"}
          <p class="support">Connected to an external node (<code>attached_pilot</code>); this window cannot stop the external node.</p>
        {/if}
      </section>

      <section class="panel">
        <h2>Network profile</h2>
        <form class="stack" onsubmit={(event) => { event.preventDefault(); void applyConnection(); }}>
          <div class="field-grid">
            <label>Node API (loopback)<input bind:value={apiAddr} placeholder="127.0.0.1:14202" required /></label>
            <label>API token file<input bind:value={bearerTokenFile} placeholder="Required for write operations" /></label>
            <label>Miner IPC address<input bind:value={minerCtrlEndpoint} /></label>
            <label>Miner token file<input bind:value={minerCtrlTokenFile} placeholder="Token file path" /></label>
          </div>
          <div class="form-actions"><button class="action subtle" disabled={connecting}>{connecting ? "Connecting…" : "Connect manually"}</button></div>
        </form>
        <details class="advanced-details" style="margin-top: 12px">
          <summary>Advanced connection settings</summary>
          {#if connProfile}
            <p class="support" style="margin: 6px 0">
              Profile: <strong>{connProfile.pilot_name ?? "Default local testnet"}</strong> · VPN: {connProfile.vpn_mode ?? "—"} · Peers: {connProfile.peers.length ? connProfile.peers.join(", ") : "Not configured"}
              {#if connProfile.profile_sha3_384}<br />SHA3-384: <code>{shortId(connProfile.profile_sha3_384)}</code>{/if}
            </p>
          {/if}
          {#if profileErr}<div class="message" role="status"><span>{profileErr}</span></div>{/if}
          {#if profileNotice}<div class="notice" role="status">{profileNotice}</div>{/if}
          <div class="stack">
            <label>Profile JSON<textarea bind:value={profileImportJson} rows="3" placeholder={'{"schema_version":"upow-pilot-profile-v1",...}'}></textarea></label>
            <label>Expected SHA3-384 (optional)<input bind:value={profileImportSha3} placeholder="96 hex" /></label>
            <button class="action subtle" type="button" onclick={() => void importPilotProf()}>Verify and save profile</button>
            <label>Connect manually<input bind:value={manualPeer} placeholder="Private IP:port" /></label>
            <button class="action subtle" type="button" disabled={addingPeer || !manualPeer.trim()} onclick={() => void connectManualPeer()}>Add peer for this session</button>
            {#if peerNotice}<div class="notice" role="status">{peerNotice}</div>{/if}
          </div>
        </details>
      </section>
    {/if}
    </div>
    {/key}
  </main>
  </div>
  {#if showPruneConfirmModal}
    <div class="modal-backdrop" role="dialog" aria-modal="true" aria-labelledby="prune-modal-title">
      <div class="modal-card">
        <h3 id="prune-modal-title">Switch from archive to pruned node</h3>
        <p class="support">
          This may delete local block bodies older than the most recent 512 blocks.
          Current UTXOs, headers and wallet keys are preserved. Returning to archive mode requires downloading older bodies from peers.
        </p>
        <label class="checkbox-row">
          <input type="checkbox" bind:checked={pruneNowAfterSwitch} />
          <span>Prune the running node now, retaining 512 blocks (<code>POST /v1/storage/prune</code>)</span>
        </label>
        <div class="form-actions">
          <button class="action subtle" type="button" onclick={() => (showPruneConfirmModal = false)}>Cancel</button>
          <button class="action danger" type="button" disabled={roleBusy} onclick={() => void selectRole("pruned_validator", true)}>Confirm switch</button>
        </div>
      </div>
    </div>
  {/if}
  {#if menu}
    {#key menu}
      <ContextMenu x={menu.x} y={menu.y} items={menu.items} opener={menu.trigger} dismiss={dismissMenu} />
    {/key}
  {/if}
  <div class={["copy-feedback", { visible: Boolean(feedback) }]} role="status" aria-live="polite">{feedback}</div>
</div>
