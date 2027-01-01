package local.upow.testnet1.ui

import android.content.Context
import android.os.Handler
import android.os.Looper
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import local.upow.testnet1.BuildConfig
import local.upow.testnet1.TxJournalStore
import local.upow.testnet1.UpowNative
import local.upow.testnet1.WalletKeyProtector
import local.upow.testnet1.data.ActivityFilter
import local.upow.testnet1.data.ActivityItem
import local.upow.testnet1.data.ActivityKind
import local.upow.testnet1.data.BalanceBreakdown
import local.upow.testnet1.data.EXPECTED_CHAIN_ID
import local.upow.testnet1.data.EXPECTED_GENESIS_ID
import local.upow.testnet1.data.GatewayClient
import local.upow.testnet1.data.MultiSendRow
import local.upow.testnet1.data.NETWORK_LABEL
import local.upow.testnet1.data.NetworkProfileInfo
import local.upow.testnet1.data.PreparedOutputRow
import local.upow.testnet1.data.PreparedTransferDraft
import local.upow.testnet1.data.SpendReadinessDecision
import local.upow.testnet1.data.TransferMode
import local.upow.testnet1.data.TransferReceiptState
import local.upow.testnet1.data.UserSettings
import local.upow.testnet1.data.UserSettingsStore
import local.upow.testnet1.data.WalletAccountItem
import local.upow.testnet1.data.WalletDataState
import local.upow.testnet1.data.WatchOnlyStore
import local.upow.testnet1.data.evaluateSpendReadiness
import local.upow.testnet1.data.formatUpowAtomic
import local.upow.testnet1.data.isAllowedGatewayUrl
import local.upow.testnet1.data.mergeAndDeduplicateActivity
import local.upow.testnet1.data.validateBalanceSnapshotFields
import java.util.concurrent.atomic.AtomicBoolean
import local.upow.testnet1.miner.MinerController
import local.upow.testnet1.notifications.UpowNotifier
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.math.BigInteger

enum class AppDest(val label: String) {
    OVERVIEW("Home"),
    WALLET("Wallet"),
    MINER("Miner"),
    ACTIVITY("Activity"),
    SETTINGS("Settings"),
}

data class AppUiState(
    val activeDest: AppDest = AppDest.OVERVIEW,
    val settings: UserSettings = UserSettings(),
    val hideBalances: Boolean = false,
    val accounts: List<WalletAccountItem> = emptyList(),
    val activeAccountId: String = "",
    val balance: BalanceBreakdown = BalanceBreakdown(),
    val activity: List<ActivityItem> = emptyList(),
    val activityFilter: ActivityFilter = ActivityFilter.ALL,
    val activityQuery: String = "",
    val activityPage: Int = 1,
    val activityOffset: Int = 0,
    val activityNextOffset: Int? = null,
    val activityHasMore: Boolean = false,
    val historyComplete: Boolean = true,
    val historyLoading: Boolean = false,
    val gatewayUrl: String = "https://${BuildConfig.GATEWAY_HOST}",
    val gatewayReadToken: String = "",
    val gatewaySubmitToken: String = "",
    val gatewayWorkToken: String = "",
    val profile: NetworkProfileInfo = NetworkProfileInfo(),
    val transferMode: TransferMode = TransferMode.SEND,
    val sendRecipient: String = "",
    val sendAmount: String = "",
    val burnAmount: String = "",
    val multiSendRows: List<MultiSendRow> = listOf(MultiSendRow(1), MultiSendRow(2)),
    val walletBusy: Boolean = false,
    val pendingDraft: PreparedTransferDraft? = null,
    val latestReceipt: TransferReceiptState? = null,
    val backupExportCode: String? = null,
    val backupExportPath: String? = null,
    val selectedActivity: ActivityItem? = null,
    val snackbarMessage: String? = null,
    val isRefreshing: Boolean = false,
    val hasNewActivityCue: Boolean = false,
    val watchOnlyCount: Int = 0,
    val journalError: String? = null,
) {
    val activeAccount: WalletAccountItem?
        get() = accounts.firstOrNull { it.id == activeAccountId }

    val spendReadiness: SpendReadinessDecision
        get() = evaluateSpendReadiness(activeAccount, balance, walletBusy)
}

/**
 * Central state holder bridging Jetpack Compose UI with Rust JNI (`UpowNative`),
 * AndroidKeyStore (`WalletKeyProtector`), durable K14 journal (`TxJournalStore`),
 * and the strict HTTPS gateway (`GatewayClient`).
 */
class UpowAppState(
    private val appContext: Context,
    private val nowMsProvider: () -> Long = { System.currentTimeMillis() },
) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val _ui = MutableStateFlow(AppUiState())
    val ui: StateFlow<AppUiState> = _ui.asStateFlow()

    private var readEpoch = 0
    private var readInFlight = false
    private var readQueued = false
    private val createImportLock = AtomicBoolean(false)
    private val baselineNotifiedAccounts = HashSet<String>()
    private val knownIncomingTxids = HashMap<String, MutableSet<String>>()
    private var nextMultiId = 3

    private fun walletsDir(): File = File(appContext.filesDir, "wallets")

    private fun activePrefs() = appContext.getSharedPreferences("upow_ui_prefs", Context.MODE_PRIVATE)
    private fun cachePrefs() = appContext.getSharedPreferences("upow_balance_cache_v1", Context.MODE_PRIVATE)

    private fun cacheKey(ownerHex: String): String =
        "$EXPECTED_CHAIN_ID:${EXPECTED_GENESIS_ID.take(16)}:${ownerHex.lowercase()}"

    private fun saveBalanceCache(ownerHex: String, b: BalanceBreakdown) {
        if (!b.isLoaded) return
        val obj = JSONObject()
            .put("chain_id", EXPECTED_CHAIN_ID)
            .put("genesis_id", EXPECTED_GENESIS_ID)
            .put("owner_hex", ownerHex.lowercase())
            .put("total_atomic", b.totalAtomic.toString())
            .put("spendable_atomic", b.spendableAtomic.toString())
            .put("immature_atomic", b.immatureAtomic.toString())
            .put("tip_height", b.tipHeight)
            .put("tip_id", b.tipId)
            .put("source_node_id", b.sourceNodeId)
            .put("source_role", b.sourceRole)
            .put("fetched_at_utc", b.fetchedAtUtc)
        cachePrefs().edit().putString(cacheKey(ownerHex), obj.toString()).apply()
    }

    private fun loadBalanceCache(acct: WalletAccountItem): BalanceBreakdown? = runCatching {
        val raw = cachePrefs().getString(cacheKey(acct.ownerHex), null) ?: return null
        val obj = JSONObject(raw)
        val parsed = validateBalanceSnapshotFields(
            expectedOwnerHex = acct.ownerHex,
            ownerHex = obj.optString("owner_hex"),
            chainId = obj.optString("chain_id"),
            genesisId = obj.optString("genesis_id"),
            totalStr = obj.optString("total_atomic"),
            spendableStr = obj.optString("spendable_atomic"),
            immatureStr = obj.optString("immature_atomic"),
            tipHeight = obj.optLong("tip_height", -1L),
            tipId = obj.optString("tip_id"),
            stale = true,
            staleReason = "cached_snapshot",
            sourceNodeId = obj.optString("source_node_id", "cache"),
            sourceRole = obj.optString("source_role", "local_cache"),
            fetchedAtUtc = obj.optString("fetched_at_utc", "—"),
            observationConfidence = "cached_unverified",
            recoveryHint = "Showing last verified balance while refreshing.",
        )
        if (!parsed.ok) return null
        val lockedBi = if (acct.isWatchOnly) BigInteger.ZERO
        else TxJournalStore.pendingOutgoingTotal(appContext, EXPECTED_CHAIN_ID, acct.id).min(parsed.spendableAtomic)
        BalanceBreakdown(
            availableAtomic = parsed.spendableAtomic.subtract(lockedBi),
            spendableAtomic = parsed.spendableAtomic,
            immatureAtomic = parsed.immatureAtomic,
            lockedAtomic = lockedBi,
            totalAtomic = parsed.totalAtomic,
            tipHeight = parsed.tipHeight,
            tipId = parsed.tipId,
            sourceNodeId = parsed.sourceNodeId,
            sourceRole = parsed.sourceRole,
            fetchedAtUtc = parsed.fetchedAtUtc,
            staleReason = parsed.staleReason,
            observationConfidence = parsed.observationConfidence,
            recoveryHint = parsed.recoveryHint,
            dataState = WalletDataState.STALE_CACHED,
            canSpend = false,
            isLoaded = true,
            isStale = true,
            error = null,
        )
    }.getOrNull()

    fun bootstrap() {
        // K07: Do NOT unconditionally wipe pending_* seals before loading Rust accounts.json!
        val prefs = activePrefs()
        val loadedSettings = UserSettingsStore.load(appContext)
        MinerController.applySettings(loadedSettings)
        val savedHide = if (prefs.contains("hide_balances")) {
            prefs.getBoolean("hide_balances", loadedSettings.hideBalancesByDefault)
        } else {
            loadedSettings.hideBalancesByDefault
        }
        val savedGw = prefs.getString("gateway_url", null)
        val gw = if (savedGw != null && isAllowedGatewayUrl(savedGw, BuildConfig.GATEWAY_HOSTS)) {
            savedGw
        } else {
            "https://${BuildConfig.GATEWAY_HOST}"
        }
        val jErr = runCatching { TxJournalStore.loadHealthError(appContext) }.getOrNull()
        _ui.update { it.copy(settings = loadedSettings, hideBalances = savedHide, gatewayUrl = gw, journalError = jErr) }
        restorePilotProfile()
        loadAccounts(autoFillMining = true)
    }

    fun updateSettings(next: UserSettings) {
        val norm = next.normalized()
        val saved = UserSettingsStore.save(appContext, norm)
        MinerController.applySettings(norm)
        _ui.update {
            it.copy(
                settings = norm,
                hideBalances = if (norm.hideBalancesByDefault != it.settings.hideBalancesByDefault) {
                    norm.hideBalancesByDefault
                } else {
                    it.hideBalances
                },
            )
        }
        if (!saved) {
            postMessage("Failed to save settings to device storage.")
        }
    }

    fun consumeSnackbar() {
        _ui.update { it.copy(snackbarMessage = null) }
    }

    fun postMessage(msg: String) {
        _ui.update { it.copy(snackbarMessage = msg) }
    }

    fun navigate(dest: AppDest) {
        _ui.update { it.copy(activeDest = dest) }
        if (dest == AppDest.OVERVIEW || dest == AppDest.ACTIVITY || dest == AppDest.WALLET) {
            if (_ui.value.activeAccountId.isNotEmpty() && !readInFlight) {
                refreshActiveAccount()
            }
        }
    }

    fun openSettings(open: Boolean) {
        _ui.update { it.copy(activeDest = if (open) AppDest.SETTINGS else AppDest.OVERVIEW) }
    }

    fun toggleHideBalances() {
        val next = !_ui.value.hideBalances
        activePrefs().edit().putBoolean("hide_balances", next).apply()
        _ui.update { it.copy(hideBalances = next) }
    }

    fun setActivityFilter(filter: ActivityFilter) {
        _ui.update { it.copy(activityFilter = filter, activityPage = 1, activityOffset = 0) }
        loadActivityPage(offset = 0)
    }

    fun loadActivityPage(offset: Int) {
        val snap = _ui.value
        val acct = snap.activeAccount ?: return
        val base = snap.gatewayUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(base, BuildConfig.GATEWAY_HOSTS)) return
        val pageSize = snap.settings.activityPageSize.coerceIn(1, 100)
        val safeOffset = offset.coerceAtLeast(0)
        val dir = when (snap.activityFilter) {
            ActivityFilter.RECEIVED -> "incoming"
            ActivityFilter.SENT, ActivityFilter.BURNS -> "outgoing"
            ActivityFilter.MINING -> "reward"
            else -> "all"
        }
        val expectedEpoch = readEpoch
        _ui.update { it.copy(historyLoading = true) }
        Thread {
            val res = runCatching {
                GatewayClient.fetchWalletActivity(
                    baseUrl = base,
                    ownerHex = acct.ownerHex,
                    direction = dir,
                    offset = safeOffset,
                    limit = pageSize,
                    bearer = snap.gatewayReadToken,
                )
            }.getOrNull()
            mainHandler.post {
                if (expectedEpoch != readEpoch || _ui.value.activeAccountId != acct.id) return@post
                if (res == null || res.first !in 200..299) {
                    _ui.update { it.copy(historyLoading = false) }
                    return@post
                }
                val body = runCatching { JSONObject(res.second) }.getOrNull()
                val arr = body?.optJSONArray("activity")
                val nextOff = if (body != null && body.has("next_offset") && !body.isNull("next_offset")) {
                    body.optInt("next_offset").takeIf { it > safeOffset }
                } else null
                val tipH = body?.optLong("tip_height", snap.balance.tipHeight) ?: snap.balance.tipHeight
                val remoteItems = buildList {
                    if (arr != null) {
                        for (i in 0 until arr.length()) {
                            val r = arr.optJSONObject(i) ?: continue
                            val rawKind = r.optString("kind")
                            val txid = r.optString("txid")
                            if (txid.isBlank()) continue
                            val net = r.optString("net_atomic", "0").toBigIntegerOrNull() ?: BigInteger.ZERO
                            val burn = r.optString("burn_atomic", "0").toBigIntegerOrNull() ?: BigInteger.ZERO
                            val fee = r.optString("fee_atomic", "0").toBigIntegerOrNull() ?: BigInteger.ZERO
                            val h = if (r.has("height") && !r.isNull("height")) r.optLong("height") else null
                            val ts = r.optLong("timestamp", r.optLong("time", 0L))
                            val kind = when {
                                rawKind == "reward" -> ActivityKind.MINING
                                rawKind == "incoming" -> ActivityKind.RECEIVED
                                rawKind == "outgoing" && burn > BigInteger.ZERO -> ActivityKind.BURN
                                rawKind == "outgoing" -> ActivityKind.SENT
                                rawKind == "burn" -> ActivityKind.BURN
                                else -> ActivityKind.INTERNAL
                            }
                            val confs = if (h != null && tipH >= h) (tipH - h + 1L) else 0L
                            val status = when {
                                h == null -> "Pending"
                                kind == ActivityKind.MINING && confs < 100L -> "Immature"
                                else -> "Confirmed"
                            }
                            add(
                                ActivityItem(
                                    txid = txid,
                                    kind = kind,
                                    status = status,
                                    netAtomic = net,
                                    feeAtomic = fee,
                                    burnAtomic = burn,
                                    blockHeight = h,
                                    confirmations = confs,
                                    timestampUnix = ts,
                                    summary = r.optString("summary", ""),
                                    source = "gateway",
                                ),
                            )
                        }
                    }
                }
                val journalItems = if (safeOffset == 0 && !acct.isWatchOnly) {
                    TxJournalStore.listForAccount(appContext, EXPECTED_CHAIN_ID, acct.id).map { j ->
                        val isBurn = j.burnAtomic > BigInteger.ZERO
                        val kind = when {
                            isBurn -> ActivityKind.BURN
                            j.status in setOf("queued", "submitted", "pending", "rate_limited", "unknown") -> ActivityKind.PENDING
                            else -> ActivityKind.SENT
                        }
                        val totalOut = j.amountAtomic.add(j.feeAtomic).add(j.burnAtomic)
                        ActivityItem(
                            txid = j.txid,
                            kind = kind,
                            status = j.status.replaceFirstChar { it.uppercase() },
                            netAtomic = totalOut.negate(),
                            feeAtomic = j.feeAtomic,
                            burnAtomic = j.burnAtomic,
                            blockHeight = j.blockHeight,
                            confirmations = j.confirmations,
                            timestampUnix = j.updatedAtUnix,
                            summary = j.recipient.ifBlank { if (isBurn) "Protocol Burn" else "" },
                            source = "journal",
                            isFirstObservation = true,
                        )
                    }
                } else emptyList()
                val merged = mergeAndDeduplicateActivity(remoteItems, journalItems)
                val complete = body?.optBoolean("history_complete", false) == true && nextOff == null
                _ui.update {
                    it.copy(
                        activity = merged,
                        activityOffset = safeOffset,
                        activityPage = (safeOffset / pageSize) + 1,
                        activityNextOffset = nextOff,
                        activityHasMore = nextOff != null,
                        historyComplete = complete,
                        historyLoading = false,
                    )
                }
            }
        }.start()
    }

    fun setActivityQuery(q: String) {
        _ui.update { it.copy(activityQuery = q) }
    }

    fun clearNewActivityCue() {
        _ui.update { it.copy(hasNewActivityCue = false) }
    }

    fun selectActivity(item: ActivityItem?) {
        _ui.update { it.copy(selectedActivity = item) }
    }

    fun setTransferMode(mode: TransferMode) {
        _ui.update { it.copy(transferMode = mode, pendingDraft = null) }
    }

    fun setSendRecipient(v: String) = _ui.update { it.copy(sendRecipient = v, pendingDraft = null) }
    fun setSendAmount(v: String) = _ui.update { it.copy(sendAmount = v, pendingDraft = null) }
    fun setBurnAmount(v: String) = _ui.update { it.copy(burnAmount = v, pendingDraft = null) }

    fun updateMultiRow(id: Int, address: String? = null, amount: String? = null) {
        _ui.update { s ->
            s.copy(
                pendingDraft = null,
                multiSendRows = s.multiSendRows.map { row ->
                    if (row.id == id) {
                        row.copy(
                            address = address ?: row.address,
                            amount = amount ?: row.amount,
                        )
                    } else {
                        row
                    }
                },
            )
        }
    }

    fun addMultiRow() {
        val id = nextMultiId++
        _ui.update { it.copy(pendingDraft = null, multiSendRows = it.multiSendRows + MultiSendRow(id)) }
    }

    fun removeMultiRow(id: Int) {
        _ui.update { s ->
            if (s.multiSendRows.size <= 1) s
            else s.copy(pendingDraft = null, multiSendRows = s.multiSendRows.filterNot { it.id == id })
        }
    }

    fun dismissDraft() = _ui.update { it.copy(pendingDraft = null) }
    fun dismissReceipt() = _ui.update { it.copy(latestReceipt = null) }
    fun dismissBackupExport() = _ui.update { it.copy(backupExportCode = null, backupExportPath = null) }

    fun updateGatewayConfig(url: String, readTok: String, submitTok: String, workTok: String) {
        val trimmed = url.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(trimmed, BuildConfig.GATEWAY_HOSTS)) {
            postMessage("Gateway URL rejected. Use an authorized testnet HTTPS host.")
            return
        }
        readEpoch++
        activePrefs().edit().putString("gateway_url", trimmed).apply()
        _ui.update {
            it.copy(
                gatewayUrl = trimmed,
                gatewayReadToken = readTok.trim(),
                gatewaySubmitToken = submitTok.trim(),
                gatewayWorkToken = workTok.trim(),
                balance = BalanceBreakdown(),
                pendingDraft = null,
            )
        }
        postMessage("Gateway updated.")
        refreshActiveAccount()
    }

    private fun restorePilotProfile() {
        val localFile = File(appContext.filesDir, "pilot-profile.json")
        val saved = if (localFile.isFile) runCatching { localFile.readText() }.getOrNull() else null
        val bundled = runCatching {
            appContext.assets.open("pilot-profile.json").bufferedReader().use { it.readText() }
        }.getOrNull()
        val chosen = when {
            saved == null -> bundled
            bundled != null && isNewerPilotProfile(bundled, saved) -> bundled
            else -> saved
        } ?: return
        importProfileJson(chosen, silent = true)
    }

    private fun isNewerPilotProfile(bundled: String, saved: String): Boolean = runCatching {
        val next = JSONObject(bundled.trimStart('\uFEFF'))
        val cur = JSONObject(saved.trimStart('\uFEFF'))
        if (cur.optString("expected_chain_id_hex") != EXPECTED_CHAIN_ID &&
            next.optString("expected_chain_id_hex") == EXPECTED_CHAIN_ID
        ) {
            return true
        }
        listOf("pilot_name", "network_profile", "expected_chain_id_hex", "expected_genesis_id_hex")
            .all { next.getString(it) == cur.getString(it) } &&
            next.getInt("profile_version") > cur.getInt("profile_version")
    }.getOrDefault(false)

    fun importProfileJson(rawInput: String, silent: Boolean = false) {
        val raw = rawInput.trimStart('\uFEFF').trim()
        if (raw.isEmpty()) {
            _ui.update { it.copy(profile = it.profile.copy(feedback = "Paste upow-pilot-profile-v1 JSON.", isError = true)) }
            return
        }
        val obj = runCatching { JSONObject(UpowNative.nativeValidatePilotProfile(raw)) }.getOrNull()
        if (obj == null || !obj.optBoolean("ok")) {
            _ui.update {
                it.copy(
                    profile = it.profile.copy(
                        feedback = obj?.optString("error") ?: "Profile validation failed.",
                        isError = true,
                    ),
                )
            }
            return
        }
        val prof = obj.getJSONObject("profile")
        val peers = prof.optJSONArray("archive_peers") ?: JSONArray()
        val peerCount = peers.length().coerceAtLeast(if (prof.optString("archive_peer").isNotBlank()) 1 else 0)
        val sha = obj.optString("profile_sha3_384", "")
        val gwUrl = prof.optString("gateway_https_url", "").trim().trimEnd('/')
        File(appContext.filesDir, "pilot-profile.json").writeText(raw)
        _ui.update { s ->
            val nextGw = if (gwUrl.isNotEmpty() && isAllowedGatewayUrl(gwUrl, BuildConfig.GATEWAY_HOSTS)) gwUrl else s.gatewayUrl
            if (nextGw != s.gatewayUrl) readEpoch++
            s.copy(
                gatewayUrl = nextGw,
                profile = NetworkProfileInfo(
                    ownerLabel = prof.optString("owner_label", "testnet"),
                    version = prof.optInt("profile_version", 1),
                    vpnMode = prof.optString("vpn_mode", "https"),
                    peerCount = peerCount,
                    shaPrefix = sha.take(16),
                    rawJson = raw,
                    feedback = if (silent) "" else "Profile loaded.",
                    isError = false,
                ),
            )
        }
        if (!silent) {
            postMessage("Network profile imported.")
            refreshActiveAccount()
        }
    }

    fun loadAccounts(autoFillMining: Boolean = false) {
        val dir = walletsDir().absolutePath
        Thread {
            val raw = runCatching { UpowNative.nativeListWalletAccounts(dir) }
                .getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "wallet error").toString() }
            mainHandler.post {
                applyAccountListJson(raw, autoFillMining)
            }
        }.start()
    }

    private fun applyAccountListJson(raw: String, autoFillMining: Boolean) {
        val obj = runCatching { JSONObject(raw) }.getOrNull() ?: return
        if (!obj.optBoolean("ok")) {
            postMessage(obj.optString("error", "Could not read wallets."))
            return
        }
        val nativeActive = obj.optString("active_account_id", "")
        val nativeArr = obj.optJSONArray("accounts") ?: JSONArray()
        val nativeItems = buildList {
            for (i in 0 until nativeArr.length()) {
                val a = nativeArr.getJSONObject(i)
                val pendOp = if (a.has("pending_op_id") && !a.isNull("pending_op_id")) {
                    a.optString("pending_op_id", "").ifBlank { null }
                } else null
                add(
                    WalletAccountItem(
                        id = a.optString("id"),
                        label = a.optString("label", "Account ${i + 1}"),
                        address = a.optString("address"),
                        ownerHex = a.optString("owner_hex"),
                        isWatchOnly = false,
                        createdAtUnix = a.optLong("created_at_unix", 0L),
                        pendingOpId = pendOp,
                    ),
                )
            }
        }
        // K07: Reconcile any staged pending_* seals ONLY against verified Rust pending_op_ids.
        val referencedOps = nativeItems.mapNotNull { it.pendingOpId }.toSet()
        runCatching {
            WalletKeyProtector.reconcileOrphanedPending(
                appContext,
                referencedOpIds = referencedOps,
                registryLoadedOk = true,
            )
        }
        for (acct in nativeItems) {
            val opId = acct.pendingOpId ?: continue
            val dir = walletsDir().absolutePath
            Thread {
                runCatching {
                    val pass = WalletKeyProtector.openPending(appContext, opId) ?: return@runCatching
                    val reopen = JSONObject(UpowNative.nativeVerifyWalletReopen(dir, acct.id, pass))
                    if (reopen.optBoolean("ok")) {
                        WalletKeyProtector.bindAccount(appContext, WalletKeyProtector.pendingTagFor(opId), acct.id)
                        UpowNative.nativeFinalizeWalletAccount(dir, acct.id, opId)
                        mainHandler.post { loadAccounts(autoFillMining = false) }
                    }
                }
            }.start()
        }
        val watchItems = WatchOnlyStore.list(appContext)
        val combined = nativeItems + watchItems
        val savedActive = activePrefs().getString("selected_account_id", null)
        val nextActiveId = when {
            combined.any { it.id == savedActive } && savedActive != null -> savedActive
            nativeItems.any { it.id == nativeActive } -> nativeActive
            else -> combined.firstOrNull()?.id.orEmpty()
        }
        val withActive = combined.map { it.copy(isActive = it.id == nextActiveId) }
        val activeChanged = nextActiveId != _ui.value.activeAccountId
        if (activeChanged) {
            readEpoch++
            readInFlight = false
            readQueued = false
        }
        val activeAcct = withActive.firstOrNull { it.id == nextActiveId }
        val cachedBal = if (activeChanged && activeAcct != null) loadBalanceCache(activeAcct) else null
        _ui.update {
            it.copy(
                accounts = withActive,
                activeAccountId = nextActiveId,
                watchOnlyCount = watchItems.size,
                balance = if (activeChanged) (cachedBal ?: BalanceBreakdown()) else it.balance,
                activity = if (activeChanged) emptyList() else it.activity,
                pendingDraft = if (activeChanged) null else it.pendingDraft,
                latestReceipt = if (activeChanged) null else it.latestReceipt,
            )
        }
        val activeAddr = withActive.firstOrNull { it.id == nextActiveId }?.address.orEmpty()
        if (autoFillMining && MinerController.state.value.payoutAddress.isBlank() && activeAddr.isNotEmpty()) {
            MinerController.setPayoutAddress(activeAddr)
        }
        if (nextActiveId.isNotEmpty()) refreshActiveAccount()
    }

    fun selectAccount(id: String) {
        val target = _ui.value.accounts.firstOrNull { it.id == id } ?: return
        activePrefs().edit().putString("selected_account_id", id).apply()
        readEpoch++
        readInFlight = false
        readQueued = false
        val cachedBal = loadBalanceCache(target)
        _ui.update { s ->
            s.copy(
                activeAccountId = id,
                accounts = s.accounts.map { it.copy(isActive = it.id == id) },
                balance = cachedBal ?: BalanceBreakdown(),
                activity = emptyList(),
                pendingDraft = null,
                latestReceipt = null,
                sendRecipient = "",
                sendAmount = "",
                burnAmount = "",
            )
        }
        if (!target.isWatchOnly) {
            val dir = walletsDir().absolutePath
            Thread { runCatching { UpowNative.nativeSetActiveWalletAccount(dir, id) } }.start()
        }
        refreshActiveAccount()
    }

    fun createAccount(label: String, manualPass: String, onDone: (Boolean, String) -> Unit = { _, _ -> }) {
        if (!createImportLock.compareAndSet(false, true)) return
        if (_ui.value.walletBusy) {
            createImportLock.set(false)
            return
        }
        if (manualPass.isNotEmpty() && manualPass.length < 8) {
            createImportLock.set(false)
            onDone(false, "Use at least 8 characters or leave blank for Android Keystore.")
            return
        }
        _ui.update { it.copy(walletBusy = true) }
        val dir = walletsDir().absolutePath
        Thread {
            val resRaw = runCatching {
                val opId = WalletKeyProtector.createPendingOpId()
                val tag = WalletKeyProtector.pendingTagFor(opId)
                val pass = manualPass.ifEmpty {
                    WalletKeyProtector.generateAndSealPassphrase(appContext, tag)
                }
                val out = UpowNative.nativeCreateWalletAccountWithOp(dir, label.trim(), pass, opId)
                val parsed = JSONObject(out)
                if (!parsed.optBoolean("ok")) {
                    if (manualPass.isEmpty()) WalletKeyProtector.discardPending(appContext, tag)
                    return@runCatching out
                }
                val cid = parsed.optJSONObject("created")?.optString("id", "").orEmpty()
                if (cid.isEmpty()) {
                    throw IllegalStateException("Created account missing ID; key seal preserved.")
                }
                // K07: Verify keystore re-opens before binding & finalizing.
                val reopen = JSONObject(UpowNative.nativeVerifyWalletReopen(dir, cid, pass))
                if (!reopen.optBoolean("ok")) {
                    throw IllegalStateException(reopen.optString("error", "Wallet reopen verification failed."))
                }
                if (manualPass.isEmpty()) {
                    WalletKeyProtector.bindAccount(appContext, tag, cid)
                }
                val finalized = JSONObject(UpowNative.nativeFinalizeWalletAccount(dir, cid, opId))
                if (!finalized.optBoolean("ok")) {
                    throw IllegalStateException(finalized.optString("error", "Could not finalize wallet account."))
                }
                out
            }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "create failed").toString() }
            mainHandler.post {
                createImportLock.set(false)
                _ui.update { it.copy(walletBusy = false) }
                val parsed = runCatching { JSONObject(resRaw) }.getOrNull()
                if (parsed?.optBoolean("ok") == true) {
                    val cid = parsed.optJSONObject("created")?.optString("id", "").orEmpty()
                    if (cid.isNotEmpty()) activePrefs().edit().putString("selected_account_id", cid).apply()
                    applyAccountListJson(resRaw, autoFillMining = true)
                    postMessage("Encrypted ML-DSA-44 account created.")
                    onDone(true, "Account created.")
                } else {
                    val err = parsed?.optString("error") ?: resRaw
                    postMessage(err)
                    onDone(false, err)
                }
            }
        }.start()
    }

    fun addWatchOnlyAccount(label: String, rawAddress: String, onDone: (Boolean, String) -> Unit) {
        Thread {
            val validated = runCatching { JSONObject(UpowNative.nativeValidateAddress(rawAddress.trim())) }
                .getOrNull()
            if (validated == null || !validated.optBoolean("ok")) {
                mainHandler.post { onDone(false, validated?.optString("error") ?: "Invalid ut21 address.") }
                return@Thread
            }
            val addr = validated.getString("address")
            val ownerHex = validated.getString("owner_hex")
            val addRes = runCatching { WatchOnlyStore.add(appContext, label, addr, ownerHex) }
            mainHandler.post {
                addRes.onSuccess { item ->
                    activePrefs().edit().putString("selected_account_id", item.id).apply()
                    loadAccounts(autoFillMining = false)
                    postMessage("Watch-only address added.")
                    onDone(true, "Watch-only address added.")
                }.onFailure { e ->
                    onDone(false, e.message ?: "Could not add watch-only address.")
                }
            }
        }.start()
    }

    fun removeWatchOnlyAccount(id: String) {
        WatchOnlyStore.remove(appContext, id)
        if (_ui.value.activeAccountId == id) {
            activePrefs().edit().remove("selected_account_id").apply()
        }
        loadAccounts(autoFillMining = false)
        postMessage("Watch-only address removed.")
    }

    fun refreshActiveAccount() {
        val snap = _ui.value
        val acct = snap.activeAccount ?: return
        if (readInFlight) {
            readQueued = true
            return
        }
        val base = snap.gatewayUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(base, BuildConfig.GATEWAY_HOSTS)) {
            _ui.update { it.copy(balance = it.balance.copy(error = "Invalid gateway URL.", isStale = true)) }
            return
        }
        readInFlight = true
        val epoch = readEpoch
        val tok = snap.gatewayReadToken
        _ui.update { it.copy(isRefreshing = true, historyLoading = it.activity.isEmpty()) }

        Thread {
            // Bounded retry (up to 3 attempts) on HTTP 409 pinned_state_moved
            var res: Result<Pair<Int, String>> = Result.failure(IllegalStateException("no attempt"))
            for (attempt in 0 until 3) {
                res = runCatching {
                    GatewayClient.get("$base/api/wallet/${acct.ownerHex}/summary", tok, connectMs = 4500, readMs = 5500)
                }
                val code = res.getOrNull()?.first ?: -1
                if (code != 409) break
                if (attempt < 2) runCatching { Thread.sleep(250L * (attempt + 1)) }
            }
            mainHandler.post {
                readInFlight = false
                val queued = readQueued
                readQueued = false
                if (queued) refreshActiveAccount()
                if (epoch != readEpoch || acct.id != _ui.value.activeAccountId) {
                    _ui.update { it.copy(isRefreshing = false, historyLoading = false) }
                    return@post
                }
                val pair = res.getOrNull()
                if (pair == null || pair.first !in 200..299) {
                    val (dState, msg) = when {
                        pair?.first == 401 || pair?.first == 403 -> WalletDataState.PROVIDER_OUTAGE to "Gateway read access denied."
                        pair?.first == 404 -> WalletDataState.PROVIDER_OUTAGE to "Wallet API unavailable on gateway."
                        pair != null -> WalletDataState.PROVIDER_OUTAGE to "Gateway returned HTTP ${pair.first}."
                        else -> WalletDataState.OFFLINE to "Gateway unreachable. Showing last cached balance if available."
                    }
                    _ui.update {
                        it.copy(
                            isRefreshing = false,
                            historyLoading = false,
                            balance = it.balance.copy(
                                isStale = true,
                                canSpend = false,
                                dataState = if (it.balance.isLoaded) WalletDataState.STALE_CACHED else dState,
                                error = msg,
                            ),
                        )
                    }
                    return@post
                }
                val body = runCatching { JSONObject(pair.second) }.getOrNull()
                val bal = body?.optJSONObject("balance")
                val tipObj = body?.optJSONObject("active_tip")
                val parsed = validateBalanceSnapshotFields(
                    expectedOwnerHex = acct.ownerHex,
                    ownerHex = body?.optString("owner_hex"),
                    chainId = body?.optString("chain_id"),
                    genesisId = body?.optString("genesis_id"),
                    totalStr = bal?.optString("total_atomic"),
                    spendableStr = bal?.optString("spendable_atomic"),
                    immatureStr = bal?.optString("immature_atomic"),
                    tipHeight = tipObj?.optLong("height", -1L) ?: -1L,
                    tipId = tipObj?.optString("id"),
                    stale = body?.optBoolean("stale", true) ?: true,
                    staleReason = body?.optString("stale_reason", "").orEmpty(),
                    sourceNodeId = body?.optString("source_node_id", "gateway").orEmpty(),
                    sourceRole = body?.optString("source_role", "remote").orEmpty(),
                    fetchedAtUtc = body?.optString("fetched_at_utc", "—").orEmpty(),
                    observationConfidence = body?.optString("observation_confidence", "").orEmpty(),
                    recoveryHint = body?.optString("recovery_hint", "").orEmpty(),
                )
                if (body == null || bal == null || !parsed.ok) {
                    _ui.update {
                        it.copy(
                            isRefreshing = false,
                            historyLoading = false,
                            balance = it.balance.copy(
                                isStale = true,
                                canSpend = false,
                                dataState = if (it.balance.isLoaded) WalletDataState.STALE_CACHED else parsed.dataState,
                                error = parsed.error ?: "Invalid gateway balance response.",
                            ),
                        )
                    }
                    return@post
                }
                val totalBi = parsed.totalAtomic
                val spendBi = parsed.spendableAtomic
                val immBi = parsed.immatureAtomic
                val tipH = parsed.tipHeight
                val tipId = parsed.tipId
                val lockedBi = if (acct.isWatchOnly) {
                    BigInteger.ZERO
                } else {
                    TxJournalStore.pendingOutgoingTotal(appContext, EXPECTED_CHAIN_ID, acct.id).min(spendBi)
                }
                val availBi = spendBi.subtract(lockedBi)
                val staleNotice = if (parsed.stale) {
                    "Read-only snapshot (${parsed.staleReason.ifBlank { "stale" }}). Spending paused until peer agreement recovers."
                } else null
                val breakdown = BalanceBreakdown(
                    availableAtomic = availBi,
                    spendableAtomic = spendBi,
                    immatureAtomic = immBi,
                    lockedAtomic = lockedBi,
                    totalAtomic = totalBi,
                    tipHeight = tipH,
                    tipId = tipId,
                    sourceNodeId = parsed.sourceNodeId,
                    sourceRole = parsed.sourceRole,
                    fetchedAtUtc = parsed.fetchedAtUtc,
                    staleReason = parsed.staleReason,
                    observationConfidence = parsed.observationConfidence,
                    recoveryHint = parsed.recoveryHint,
                    dataState = parsed.dataState,
                    canSpend = !parsed.stale && !acct.isWatchOnly,
                    isLoaded = true,
                    isStale = parsed.stale,
                    error = staleNotice,
                )
                saveBalanceCache(acct.ownerHex, breakdown)

                val page = body.optJSONObject("recent_activity")?.takeIf {
                    it.optString("owner") == acct.ownerHex &&
                        it.optString("tip_id") == tipId &&
                        it.optLong("tip_height", -1L) == tipH
                }
                val actArr = page?.optJSONArray("activity")
                val complete = page != null && page.optBoolean("history_complete", false) && page.isNull("next_offset")
                val remoteItems = buildList {
                    if (actArr != null) {
                        for (i in 0 until actArr.length()) {
                            val r = actArr.optJSONObject(i) ?: continue
                            val rawKind = r.optString("kind")
                            val txid = r.optString("txid")
                            if (txid.isBlank()) continue
                            val net = r.optString("net_atomic", "0").toBigIntegerOrNull() ?: BigInteger.ZERO
                            val burn = r.optString("burn_atomic", "0").toBigIntegerOrNull() ?: BigInteger.ZERO
                            val fee = r.optString("fee_atomic", "0").toBigIntegerOrNull() ?: BigInteger.ZERO
                            val h = if (r.has("height") && !r.isNull("height")) r.optLong("height") else null
                            val ts = r.optLong("timestamp", r.optLong("time", 0L))
                            val kind = when {
                                rawKind == "reward" -> ActivityKind.MINING
                                rawKind == "incoming" -> ActivityKind.RECEIVED
                                rawKind == "outgoing" && burn > BigInteger.ZERO -> ActivityKind.BURN
                                rawKind == "outgoing" -> ActivityKind.SENT
                                rawKind == "burn" -> ActivityKind.BURN
                                else -> ActivityKind.INTERNAL
                            }
                            val confs = if (h != null && tipH >= h) (tipH - h + 1L) else 0L
                            val status = when {
                                h == null -> "Pending"
                                kind == ActivityKind.MINING && confs < 100L -> "Immature"
                                else -> "Confirmed"
                            }
                            add(
                                ActivityItem(
                                    txid = txid,
                                    kind = kind,
                                    status = status,
                                    netAtomic = net,
                                    feeAtomic = fee,
                                    burnAtomic = burn,
                                    blockHeight = h,
                                    confirmations = confs,
                                    timestampUnix = ts,
                                    summary = r.optString("summary", ""),
                                    source = "gateway",
                                ),
                            )
                        }
                    }
                }
                val journalItems = if (acct.isWatchOnly) {
                    emptyList()
                } else {
                    TxJournalStore.listForAccount(appContext, EXPECTED_CHAIN_ID, acct.id).map { j ->
                        val isBurn = j.burnAtomic > BigInteger.ZERO
                        val kind = when {
                            isBurn -> ActivityKind.BURN
                            j.status in setOf("queued", "submitted", "pending", "rate_limited", "unknown") -> ActivityKind.PENDING
                            else -> ActivityKind.SENT
                        }
                        val totalOut = j.amountAtomic.add(j.feeAtomic).add(j.burnAtomic)
                        ActivityItem(
                            txid = j.txid,
                            kind = kind,
                            status = j.status.replaceFirstChar { it.uppercase() },
                            netAtomic = totalOut.negate(),
                            feeAtomic = j.feeAtomic,
                            burnAtomic = j.burnAtomic,
                            blockHeight = j.blockHeight,
                            confirmations = j.confirmations,
                            timestampUnix = j.updatedAtUnix,
                            summary = j.recipient.ifBlank { if (isBurn) "Protocol Burn" else "" },
                            source = "journal",
                            isFirstObservation = true,
                        )
                    }
                }
                // Reconcile confirmed journal entries automatically.
                if (!acct.isWatchOnly) {
                    val confirmedMap = remoteItems.filter { it.blockHeight != null }.associateBy { it.txid.lowercase() }
                    for (j in journalItems) {
                        val match = confirmedMap[j.txid.lowercase()]
                        if (match != null && j.status.lowercase() in setOf("queued", "submitted", "pending", "rate_limited", "unknown")) {
                            TxJournalStore.updateStatus(
                                appContext,
                                EXPECTED_CHAIN_ID,
                                acct.id,
                                j.txid,
                                "confirmed",
                                confirmations = match.confirmations,
                                blockHeight = match.blockHeight,
                                note = "confirmed_on_chain",
                            )
                        }
                    }
                }
                // Deduplicated incoming transfer alerts (never replay historical items on startup!).
                val knownSet = knownIncomingTxids.getOrPut(acct.id) { HashSet() }
                val incomingNow = remoteItems.filter { it.kind == ActivityKind.RECEIVED && it.netAtomic > BigInteger.ZERO }
                if (!baselineNotifiedAccounts.contains(acct.id)) {
                    incomingNow.forEach { knownSet.add(it.txid.lowercase()) }
                    baselineNotifiedAccounts.add(acct.id)
                } else {
                    for (inc in incomingNow) {
                        if (knownSet.add(inc.txid.lowercase())) {
                            UpowNotifier.notifyIncomingTransfer(
                                appContext,
                                NETWORK_LABEL,
                                acct.id,
                                inc.txid,
                                formatUpowAtomic(inc.netAtomic),
                                confirmed = inc.blockHeight != null,
                            )
                        }
                    }
                }
                val merged = mergeAndDeduplicateActivity(remoteItems, journalItems)
                val hadItems = _ui.value.activity.size
                val grew = hadItems > 0 && merged.size > hadItems
                _ui.update {
                    it.copy(
                        balance = breakdown,
                        activity = merged,
                        historyComplete = complete,
                        historyLoading = false,
                        isRefreshing = false,
                        // K02: Invalidate pendingDraft whenever spend readiness is lost or tip moved.
                        pendingDraft = if (parsed.stale || (it.pendingDraft != null && it.pendingDraft.tipId.isNotEmpty() && it.pendingDraft.tipId != tipId)) {
                            null
                        } else {
                            it.pendingDraft
                        },
                        hasNewActivityCue = grew || it.hasNewActivityCue,
                    )
                }
            }
        }.start()
    }

    fun fillMaxAmount() {
        val snap = _ui.value
        val acct = snap.activeAccount ?: return
        val readiness = evaluateSpendReadiness(acct, snap.balance, snap.walletBusy)
        if (!readiness.ready) {
            postMessage(readiness.userMessage)
            return
        }
        val base = snap.gatewayUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(base, BuildConfig.GATEWAY_HOSTS)) {
            postMessage("Invalid gateway URL.")
            return
        }
        val intent = when (snap.transferMode) {
            TransferMode.SEND -> "send"
            TransferMode.MULTI_SEND -> "send"
            TransferMode.BURN -> "burn"
        }
        _ui.update { it.copy(walletBusy = true) }
        Thread {
            val out = runCatching {
                val (code, raw) = GatewayClient.get("$base/api/wallet/${acct.ownerHex}/utxos", snap.gatewayReadToken)
                if (code !in 200..299) error("Remote UTXO HTTP $code")
                val reserved = TxJournalStore.reservedOutpointsJson(appContext, EXPECTED_CHAIN_ID, acct.id)
                JSONObject(
                    UpowNative.nativeComputeRemoteMax(
                        walletsDir().absolutePath,
                        acct.id,
                        raw,
                        intent,
                        1,
                        reserved,
                    ),
                )
            }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "Max failed") }
            mainHandler.post {
                _ui.update { it.copy(walletBusy = false) }
                if (!out.optBoolean("ok")) {
                    postMessage(out.optString("error", "Could not calculate max."))
                    return@post
                }
                val maxStr = out.optString("max_amount", "")
                _ui.update {
                    if (it.transferMode == TransferMode.BURN) it.copy(burnAmount = maxStr)
                    else it.copy(sendAmount = maxStr)
                }
                postMessage("Max set (fee ${out.optString("fee")} UPOW).")
            }
        }.start()
    }

    fun prepareTransfer() {
        val snap = _ui.value
        val acct = snap.activeAccount ?: return
        val readiness = evaluateSpendReadiness(acct, snap.balance, snap.walletBusy)
        if (!readiness.ready) {
            postMessage(readiness.userMessage)
            return
        }
        val base = snap.gatewayUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(base, BuildConfig.GATEWAY_HOSTS)) {
            postMessage("Invalid gateway URL.")
            return
        }
        val intentStr: String
        val recipientsJson: String
        val burnStr: String
        when (snap.transferMode) {
            TransferMode.SEND -> {
                intentStr = "send"
                val rec = snap.sendRecipient.trim()
                val amt = snap.sendAmount.trim().replace(',', '.')
                if (rec.isEmpty() || amt.isEmpty()) {
                    postMessage("Enter recipient address and amount.")
                    return
                }
                recipientsJson = JSONArray().put(JSONObject().put("address", rec).put("amount", amt)).toString()
                burnStr = "0"
            }
            TransferMode.MULTI_SEND -> {
                intentStr = "multi_send"
                val validRows = snap.multiSendRows.filter { it.address.isNotBlank() || it.amount.isNotBlank() }
                if (validRows.isEmpty() || validRows.any { it.address.isBlank() || it.amount.isBlank() }) {
                    postMessage("Complete every recipient row or remove blank rows.")
                    return
                }
                val arr = JSONArray()
                validRows.forEach { r ->
                    arr.put(JSONObject().put("address", r.address.trim()).put("amount", r.amount.trim().replace(',', '.')))
                }
                recipientsJson = arr.toString()
                burnStr = "0"
            }
            TransferMode.BURN -> {
                intentStr = "burn"
                val amt = snap.burnAmount.trim().replace(',', '.')
                if (amt.isEmpty()) {
                    postMessage("Enter the burn amount.")
                    return
                }
                recipientsJson = "[]"
                burnStr = amt
            }
        }
        _ui.update { it.copy(walletBusy = true) }
        Thread {
            val reply = runCatching {
                val (code, raw) = GatewayClient.get("$base/api/wallet/${acct.ownerHex}/utxos", snap.gatewayReadToken)
                if (code !in 200..299) error("Remote UTXO HTTP $code")
                val reserved = TxJournalStore.reservedOutpointsJson(appContext, EXPECTED_CHAIN_ID, acct.id)
                JSONObject(
                    UpowNative.nativePrepareRemotePlanV2(
                        walletsDir().absolutePath,
                        acct.id,
                        raw,
                        intentStr,
                        recipientsJson,
                        burnStr,
                        reserved,
                    ),
                )
            }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "Prepare failed") }
            mainHandler.post {
                _ui.update { it.copy(walletBusy = false) }
                if (acct.id != _ui.value.activeAccountId) return@post
                if (!reply.optBoolean("ok")) {
                    postMessage(reply.optString("error", "Could not prepare transfer."))
                    return@post
                }
                val outArr = reply.optJSONArray("outputs") ?: JSONArray()
                val outputs = buildList {
                    for (i in 0 until outArr.length()) {
                        val o = outArr.getJSONObject(i)
                        add(
                            PreparedOutputRow(
                                address = o.optString("address"),
                                amount = o.optString("amount"),
                                amountAtomic = o.optString("amount_atomic"),
                            ),
                        )
                    }
                }
                _ui.update {
                    it.copy(
                        pendingDraft = PreparedTransferDraft(
                            accountId = acct.id,
                            intent = reply.optString("intent", intentStr),
                            rawPreviewJson = reply.toString(),
                            outputs = outputs,
                            recipientSummary = reply.optString("recipient", ""),
                            amount = reply.optString("amount", "0.00000000"),
                            amountAtomic = reply.optString("amount_atomic", "0"),
                            fee = reply.optString("fee", "0.00000000"),
                            feeAtomic = reply.optString("fee_atomic", "0"),
                            burn = reply.optString("burn", "0.00000000"),
                            burnAtomic = reply.optString("burn_atomic", "0"),
                            change = reply.optString("change", "0.00000000"),
                            totalDebited = reply.optString("total_debited", "0.00000000"),
                            totalDebitedAtomic = reply.optString("total_debited_atomic", "0"),
                            inputCount = reply.optInt("input_count", 0),
                            tipHeight = reply.optLong("tip_height", 0L),
                            tipId = reply.optString("tip_id", ""),
                            sourceNodeId = reply.optString("source_node_id", "gateway"),
                        ),
                    )
                }
            }
        }.start()
    }

    fun isAccountKeystoreSealed(acct: WalletAccountItem): Boolean {
        if (acct.isWatchOnly) return false
        return runCatching {
            WalletKeyProtector.openAccount(appContext, acct.id, acct.createdAtUnix) != null
        }.getOrDefault(false)
    }

    fun signAndBroadcastDraft(manualPass: String) {
        val snap = _ui.value
        val draft = snap.pendingDraft ?: return
        val acct = snap.activeAccount ?: return
        if (acct.id != draft.accountId || acct.isWatchOnly) {
            postMessage("Active account changed; review cancelled.")
            dismissDraft()
            return
        }
        val readiness = evaluateSpendReadiness(acct, snap.balance, snap.walletBusy)
        if (!readiness.ready) {
            postMessage(readiness.userMessage)
            dismissDraft()
            return
        }
        val base = snap.gatewayUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(base, BuildConfig.GATEWAY_HOSTS)) {
            postMessage("Invalid gateway URL.")
            return
        }
        val sealed = runCatching { WalletKeyProtector.openAccount(appContext, acct.id, acct.createdAtUnix) }.getOrNull()
        val pass = manualPass.ifEmpty { sealed.orEmpty() }
        if (pass.isEmpty()) {
            postMessage("Enter your wallet password to sign.")
            return
        }
        _ui.update { it.copy(walletBusy = true, pendingDraft = null) }
        Thread {
            val signed = runCatching {
                JSONObject(
                    UpowNative.nativeSignPreparedTransfer(
                        walletsDir().absolutePath,
                        acct.id,
                        draft.rawPreviewJson,
                        pass,
                    ),
                )
            }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "Signing failed") }
            if (!signed.optBoolean("ok")) {
                mainHandler.post {
                    _ui.update { it.copy(walletBusy = false) }
                    postMessage(signed.optString("error", "Signing failed."))
                }
                return@Thread
            }
            val txid = signed.getString("txid")
            val witnessId = signed.optString("witness_id", "")
            val rawHex = signed.getString("raw_tx_hex")
            val rawBytes = hexToBytes(rawHex)

            val previewObj = JSONObject(draft.rawPreviewJson)
            val planInputs = previewObj.optJSONObject("plan")?.optJSONArray("inputs")
            val reservedList = mutableListOf<String>()
            if (planInputs != null) {
                for (i in 0 until planInputs.length()) {
                    val pi = planInputs.optJSONObject(i) ?: continue
                    val pt = pi.optString("txid_hex", "")
                    val pv = pi.optInt("output_index", -1)
                    if (pt.length == 96 && pv >= 0) reservedList.add("$pt:$pv")
                }
            }
            val nowSec = System.currentTimeMillis() / 1000L
            val journalRecordRes = runCatching {
                TxJournalStore.record(
                    appContext,
                    TxJournalStore.JournalEntry(
                        chainId = EXPECTED_CHAIN_ID,
                        accountId = acct.id,
                        txid = txid,
                        recipient = draft.recipientSummary,
                        amountAtomic = draft.amountAtomic.toBigIntegerOrNull() ?: BigInteger.ZERO,
                        feeAtomic = draft.feeAtomic.toBigIntegerOrNull() ?: BigInteger.ZERO,
                        burnAtomic = draft.burnAtomic.toBigIntegerOrNull() ?: BigInteger.ZERO,
                        reservedOutpoints = reservedList,
                        status = "queued",
                        createdAtUnix = nowSec,
                        updatedAtUnix = nowSec,
                        confirmations = 0L,
                        blockHeight = null,
                        note = "signed_locally",
                    ),
                )
            }
            if (journalRecordRes.isFailure) {
                val jErr = journalRecordRes.exceptionOrNull()?.message ?: "Journal write failed."
                mainHandler.post {
                    _ui.update { it.copy(walletBusy = false, journalError = jErr) }
                    postMessage("Broadcast aborted: $jErr")
                }
                return@Thread
            }
            val submitResp = GatewayClient.postRawBytesWithHeaders(
                "$base/api/tx/submit-signed",
                rawBytes,
                snap.gatewaySubmitToken,
            )
            val classified = runCatching {
                JSONObject(
                    UpowNative.nativeClassifySubmitReceipt(
                        submitResp.statusCode,
                        submitResp.retryAfterHeader.orEmpty(),
                        submitResp.body,
                        txid,
                        witnessId,
                        1,
                    ),
                )
            }.getOrNull()
            val outcomeObj = classified?.optJSONObject("outcome")
            val outcomeKind = outcomeObj?.optString("outcome", "uncertain") ?: "uncertain"
            val nowMs = nowMsProvider()
            val retryAfterSecs = if (outcomeObj != null && outcomeObj.has("retry_after_secs") && !outcomeObj.isNull("retry_after_secs")) {
                outcomeObj.optLong("retry_after_secs").coerceIn(1L, 300L)
            } else {
                TxJournalStore.parseRetryAfterSecs(submitResp.retryAfterHeader, nowMs)
            }
            val effectiveRetrySecs = if (outcomeKind == "rate_limited") (retryAfterSecs ?: 5L) else retryAfterSecs
            val retryNotBeforeMs = if (effectiveRetrySecs != null) nowMs + effectiveRetrySecs * 1000L else 0L
            val (journalStatus, receiptStatus, canRetry, msgText) = when (outcomeKind) {
                "accepted" -> listOf("pending", "accepted", false, "Accepted by node mempool (verified AdmitReceipt).")
                "already_known" -> listOf("pending", "accepted", false, "Transaction already known by node mempool.")
                "rate_limited" -> listOf(
                    "rate_limited",
                    "rate_limited",
                    true,
                    "Rate limited (HTTP 429). Retry after ${effectiveRetrySecs ?: 5}s; inputs remain reserved.",
                )
                "explicit_rejected" -> listOf(
                    "dropped",
                    "failed",
                    false,
                    outcomeObj?.optString("message", "").orEmpty().ifBlank { "Rejected (HTTP ${submitResp.statusCode})." },
                )
                else -> listOf(
                    "unknown",
                    "unknown",
                    true,
                    outcomeObj?.optString("reason", "").orEmpty().ifBlank { "Outcome uncertain (HTTP ${submitResp.statusCode}); inputs remain reserved." },
                )
            }
            runCatching {
                TxJournalStore.updateStatus(
                    appContext,
                    EXPECTED_CHAIN_ID,
                    acct.id,
                    txid,
                    journalStatus as String,
                    note = outcomeKind,
                    retryAfterSecs = effectiveRetrySecs,
                    rawTxHex = if (receiptStatus == "accepted" || receiptStatus == "failed") "" else rawHex,
                    retryNotBeforeMs = if (receiptStatus == "accepted" || receiptStatus == "failed") 0L else retryNotBeforeMs,
                )
            }
            mainHandler.post {
                val accepted = receiptStatus == "accepted"
                _ui.update { s ->
                    s.copy(
                        walletBusy = false,
                        sendAmount = if (accepted) "" else s.sendAmount,
                        burnAmount = if (accepted) "" else s.burnAmount,
                        multiSendRows = if (accepted && draft.intent == "multi_send") listOf(MultiSendRow(nextMultiId++), MultiSendRow(nextMultiId++)) else s.multiSendRows,
                        latestReceipt = TransferReceiptState(
                            txid = txid,
                            intent = draft.intent,
                            status = receiptStatus as String,
                            httpCode = submitResp.statusCode,
                            message = msgText as String,
                            amount = draft.amount,
                            fee = draft.fee,
                            burn = draft.burn,
                            recipientSummary = draft.recipientSummary,
                            canRetry = canRetry as Boolean,
                            rawHexForRetry = if (!accepted) rawHex else "",
                            accountId = acct.id,
                            witnessId = witnessId,
                            retryAfterSecs = effectiveRetrySecs,
                            retryNotBeforeMs = retryNotBeforeMs,
                        ),
                    )
                }
                refreshActiveAccount()
            }
        }.start()
    }

    fun retryLatestReceipt() {
        val snap = _ui.value
        val rec = snap.latestReceipt ?: return
        if (!rec.canRetry || rec.rawHexForRetry.isEmpty()) return
        val nowMs = nowMsProvider()
        if (nowMs < rec.retryNotBeforeMs) {
            val waitS = (rec.retryNotBeforeMs - nowMs + 999L) / 1000L
            postMessage("Retry-After active: wait ${waitS}s before retrying.")
            return
        }
        val readiness = evaluateSpendReadiness(snap.activeAccount, snap.balance, snap.walletBusy)
        if (!readiness.ready) {
            postMessage(readiness.userMessage)
            return
        }
        val base = snap.gatewayUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(base, BuildConfig.GATEWAY_HOSTS)) return
        _ui.update { it.copy(walletBusy = true) }
        Thread {
            val submitResp = GatewayClient.postRawBytesWithHeaders(
                "$base/api/tx/submit-signed",
                hexToBytes(rec.rawHexForRetry),
                snap.gatewaySubmitToken,
            )
            val classified = runCatching {
                JSONObject(
                    UpowNative.nativeClassifySubmitReceipt(
                        submitResp.statusCode,
                        submitResp.retryAfterHeader.orEmpty(),
                        submitResp.body,
                        rec.txid,
                        rec.witnessId,
                        1,
                    ),
                )
            }.getOrNull()
            val outcomeObj = classified?.optJSONObject("outcome")
            val outcomeKind = outcomeObj?.optString("outcome", "uncertain") ?: "uncertain"
            val rNowMs = nowMsProvider()
            val retryAfterSecs = if (outcomeObj != null && outcomeObj.has("retry_after_secs") && !outcomeObj.isNull("retry_after_secs")) {
                outcomeObj.optLong("retry_after_secs").coerceIn(1L, 300L)
            } else {
                TxJournalStore.parseRetryAfterSecs(submitResp.retryAfterHeader, rNowMs)
            }
            val effectiveRetrySecs = if (outcomeKind == "rate_limited") (retryAfterSecs ?: 5L) else retryAfterSecs
            val retryNotBeforeMs = if (effectiveRetrySecs != null) rNowMs + effectiveRetrySecs * 1000L else 0L
            val (jStatus, rStatus, canRetry, msgText) = when (outcomeKind) {
                "accepted", "already_known" -> listOf("pending", "accepted", false, "Resubmitted and verified in mempool.")
                "rate_limited" -> listOf("rate_limited", "rate_limited", true, "Rate limited (HTTP 429). Retry after ${effectiveRetrySecs ?: 5}s.")
                "explicit_rejected" -> listOf("dropped", "failed", false, outcomeObj?.optString("message", "").orEmpty().ifBlank { "Rejected (HTTP ${submitResp.statusCode})." })
                else -> listOf("unknown", "unknown", true, outcomeObj?.optString("reason", "").orEmpty().ifBlank { "Outcome uncertain (HTTP ${submitResp.statusCode})." })
            }
            runCatching {
                TxJournalStore.updateStatus(
                    appContext,
                    EXPECTED_CHAIN_ID,
                    rec.accountId,
                    rec.txid,
                    jStatus as String,
                    note = "retry_$outcomeKind",
                    retryAfterSecs = effectiveRetrySecs,
                    rawTxHex = if (rStatus == "accepted" || rStatus == "failed") "" else rec.rawHexForRetry,
                    retryNotBeforeMs = if (rStatus == "accepted" || rStatus == "failed") 0L else retryNotBeforeMs,
                )
            }
            mainHandler.post {
                _ui.update { s ->
                    s.copy(
                        walletBusy = false,
                        latestReceipt = rec.copy(
                            status = rStatus as String,
                            httpCode = submitResp.statusCode,
                            message = msgText as String,
                            canRetry = canRetry as Boolean,
                            retryAfterSecs = effectiveRetrySecs,
                            retryNotBeforeMs = retryNotBeforeMs,
                        ),
                    )
                }
                refreshActiveAccount()
            }
        }.start()
    }

    fun exportBackup(currentPass: String, backupPass: String) {
        val acct = _ui.value.activeAccount ?: return
        if (acct.isWatchOnly) {
            postMessage("Watch-only addresses have no private key to back up.")
            return
        }
        val sealed = runCatching { WalletKeyProtector.openAccount(appContext, acct.id, acct.createdAtUnix) }.getOrNull()
        val cur = currentPass.ifEmpty { sealed.orEmpty() }
        if (cur.isEmpty() || backupPass.length < 8) {
            postMessage("Enter current password and a backup password (8+ characters).")
            return
        }
        Thread {
            val reply = runCatching {
                JSONObject(UpowNative.nativeExportWalletRecovery(walletsDir().absolutePath, acct.id, cur, backupPass))
            }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "backup failed") }
            val path = if (reply.optBoolean("ok")) {
                runCatching {
                    val outDir = appContext.getExternalFilesDir("backups") ?: File(appContext.filesDir, "backups")
                    outDir.mkdirs()
                    val f = File.createTempFile("${acct.id}-", ".wallet.json", outDir)
                    f.writeText(reply.getString("keystore_json"))
                    f.absolutePath
                }.getOrNull()
            } else null
            mainHandler.post {
                if (reply.optBoolean("ok")) {
                    _ui.update {
                        it.copy(
                            backupExportCode = reply.getString("recovery_code"),
                            backupExportPath = path,
                        )
                    }
                } else {
                    postMessage(reply.optString("error", "Backup failed."))
                }
            }
        }.start()
    }

    fun importBackup(rawCodeOrJson: String, recoveryPass: String, label: String, localPass: String) {
        if (!createImportLock.compareAndSet(false, true)) return
        if (rawCodeOrJson.isBlank() || recoveryPass.isBlank()) {
            createImportLock.set(false)
            postMessage("Recovery code/file and password are required.")
            return
        }
        if (localPass.isNotEmpty() && localPass.length < 8) {
            createImportLock.set(false)
            postMessage("Local password must be at least 8 characters.")
            return
        }
        _ui.update { it.copy(walletBusy = true) }
        Thread {
            val opId = WalletKeyProtector.createPendingOpId()
            val tag = WalletKeyProtector.pendingTagFor(opId)
            val rawReply = runCatching {
                val effPass = localPass.ifEmpty {
                    WalletKeyProtector.generateAndSealPassphrase(appContext, tag)
                }
                val out = UpowNative.nativeImportWalletRecoveryWithOp(
                    walletsDir().absolutePath,
                    rawCodeOrJson.trim(),
                    recoveryPass,
                    label.trim(),
                    effPass,
                    opId,
                )
                val parsed = JSONObject(out)
                if (!parsed.optBoolean("ok")) {
                    if (localPass.isEmpty()) WalletKeyProtector.discardPending(appContext, tag)
                    return@runCatching out
                }
                val cid = parsed.optJSONObject("created")?.optString("id", "").orEmpty()
                if (cid.isEmpty()) {
                    throw IllegalStateException("Imported account missing ID; key seal preserved for recovery.")
                }
                // K07: Verify keystore reopen and propagate bindAccount() errors explicitly!
                val reopen = JSONObject(UpowNative.nativeVerifyWalletReopen(walletsDir().absolutePath, cid, effPass))
                if (!reopen.optBoolean("ok")) {
                    throw IllegalStateException(reopen.optString("error", "Wallet reopen verification failed after import."))
                }
                if (localPass.isEmpty()) {
                    WalletKeyProtector.bindAccount(appContext, tag, cid)
                }
                val finalized = JSONObject(UpowNative.nativeFinalizeWalletAccount(walletsDir().absolutePath, cid, opId))
                if (!finalized.optBoolean("ok")) {
                    throw IllegalStateException(finalized.optString("error", "Could not finalize imported account."))
                }
                out
            }.getOrElse { JSONObject().put("ok", false).put("error", it.message ?: "import failed").toString() }
            val parsed = runCatching { JSONObject(rawReply) }.getOrNull()
            mainHandler.post {
                createImportLock.set(false)
                _ui.update { it.copy(walletBusy = false) }
                if (parsed?.optBoolean("ok") == true) {
                    val cid = parsed.optJSONObject("created")?.optString("id", "").orEmpty()
                    if (cid.isNotEmpty()) activePrefs().edit().putString("selected_account_id", cid).apply()
                    applyAccountListJson(rawReply, autoFillMining = true)
                    postMessage("Encrypted wallet restored.")
                } else {
                    postMessage(parsed?.optString("error") ?: "Import rejected.")
                }
            }
        }.start()
    }

    private fun hexToBytes(hex: String): ByteArray {
        val clean = hex.trim()
        return ByteArray(clean.length / 2) { i ->
            clean.substring(i * 2, i * 2 + 2).toInt(16).toByte()
        }
    }
}
