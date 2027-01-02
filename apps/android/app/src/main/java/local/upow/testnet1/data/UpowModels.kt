package local.upow.testnet1.data

import java.math.BigDecimal
import java.math.BigInteger
import java.net.URL
import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import java.time.format.DateTimeFormatter

const val EXPECTED_CHAIN_ID = "5c6927e9dd08ceea857ea9dd0367b79456eee8d650de72bcfb74e016ea0fa0cf"
const val EXPECTED_GENESIS_ID = "286b2e37a3a30637cec2e9faea2aff3d3cd098f02231151bf038a7c21eac0e67e792d6755f1b431c00329d690b8725a6"
const val NETWORK_LABEL = "UPOW-TESTNET-2"

data class WalletAccountItem(
    val id: String,
    val label: String,
    val address: String,
    val ownerHex: String,
    val isWatchOnly: Boolean = false,
    val createdAtUnix: Long = 0L,
    val isActive: Boolean = false,
    val pendingOpId: String? = null,
)

data class SpendReadinessDecision(
    val ready: Boolean,
    val reasonCode: String,
    val userMessage: String,
)

/**
 * K02: Single canonical spend readiness check shared by Overview, Wallet Max,
 * Review, Sign, and Retry actions.
 */
fun evaluateSpendReadiness(
    account: WalletAccountItem?,
    balance: BalanceBreakdown,
    walletBusy: Boolean = false,
): SpendReadinessDecision {
    if (account == null) {
        return SpendReadinessDecision(false, "no_account", "Create or select an account first.")
    }
    if (account.isWatchOnly) {
        return SpendReadinessDecision(false, "watch_only", "Watch-only accounts cannot sign or spend.")
    }
    if (!account.pendingOpId.isNullOrBlank()) {
        return SpendReadinessDecision(false, "account_pending_recovery", "Finish account verification before spending.")
    }
    if (walletBusy) {
        return SpendReadinessDecision(false, "busy", "Another wallet operation is in progress.")
    }
    if (!balance.isLoaded) {
        return SpendReadinessDecision(false, "balance_not_loaded", "Waiting for a fresh balance snapshot from the gateway.")
    }
    if (balance.isStale) {
        val reason = balance.staleReason.ifBlank { "stale" }
        return SpendReadinessDecision(
            false,
            "stale_snapshot",
            "Spending paused: snapshot is stale ($reason). Wait for healthy peer agreement.",
        )
    }
    if (balance.dataState !in setOf(WalletDataState.FRESH, WalletDataState.FRESH_ZERO)) {
        return SpendReadinessDecision(
            false,
            "data_not_fresh",
            "Spending paused until live gateway readiness recovers (${balance.dataState.name}).",
        )
    }
    if (!balance.canSpend) {
        return SpendReadinessDecision(false, "read_only", "Current snapshot is read-only; spending is paused.")
    }
    if (balance.error != null) {
        return SpendReadinessDecision(false, "balance_error", balance.error)
    }
    return SpendReadinessDecision(true, "ready", "")
}

enum class WalletDataState {
    LOADING,
    FRESH_ZERO,
    FRESH,
    STALE_CACHED,
    ISOLATED_SNAPSHOT,
    OFFLINE,
    WRONG_NETWORK,
    PROVIDER_OUTAGE,
    INVALID_DATA,
}

data class BalanceBreakdown(
    val availableAtomic: BigInteger = BigInteger.ZERO,
    val spendableAtomic: BigInteger = BigInteger.ZERO,
    val immatureAtomic: BigInteger = BigInteger.ZERO,
    val lockedAtomic: BigInteger = BigInteger.ZERO,
    val totalAtomic: BigInteger = BigInteger.ZERO,
    val tipHeight: Long = -1L,
    val tipId: String = "",
    val sourceNodeId: String = "",
    val sourceRole: String = "",
    val fetchedAtUtc: String = "",
    val staleReason: String = "",
    val observationConfidence: String = "",
    val recoveryHint: String = "",
    val dataState: WalletDataState = WalletDataState.LOADING,
    val canSpend: Boolean = false,
    val isLoaded: Boolean = false,
    val isStale: Boolean = false,
    val error: String? = null,
)

data class ParsedBalanceSnapshot(
    val ok: Boolean,
    val dataState: WalletDataState,
    val totalAtomic: BigInteger = BigInteger.ZERO,
    val spendableAtomic: BigInteger = BigInteger.ZERO,
    val immatureAtomic: BigInteger = BigInteger.ZERO,
    val tipHeight: Long = -1L,
    val tipId: String = "",
    val sourceNodeId: String = "",
    val sourceRole: String = "",
    val fetchedAtUtc: String = "",
    val stale: Boolean = true,
    val staleReason: String = "",
    val observationConfidence: String = "",
    val recoveryHint: String = "",
    val error: String? = null,
)

private val HEX96_RE = Regex("^[0-9a-fA-F]{96}$")
private val CANONICAL_UINT_RE = Regex("^(0|[1-9][0-9]*)$")

fun parseStrictNonNegativeBigInt(raw: String?): BigInteger? {
    val s = raw?.trim().orEmpty()
    if (!CANONICAL_UINT_RE.matches(s)) return null
    return s.toBigIntegerOrNull()?.takeIf { it >= BigInteger.ZERO }
}

/**
 * Validates gateway balance snapshot structure separately from freshness so an
 * isolated-but-healthy node's valid stale snapshot is displayed clearly as read-only
 * instead of being rejected as "Invalid gateway balance response."
 */
fun validateBalanceSnapshotFields(
    expectedOwnerHex: String,
    ownerHex: String?,
    chainId: String?,
    genesisId: String?,
    totalStr: String?,
    spendableStr: String?,
    immatureStr: String?,
    tipHeight: Long,
    tipId: String?,
    stale: Boolean,
    staleReason: String,
    sourceNodeId: String,
    sourceRole: String,
    fetchedAtUtc: String,
    observationConfidence: String = "",
    recoveryHint: String = "",
): ParsedBalanceSnapshot {
    if (chainId != EXPECTED_CHAIN_ID || genesisId != EXPECTED_GENESIS_ID) {
        return ParsedBalanceSnapshot(
            ok = false,
            dataState = WalletDataState.WRONG_NETWORK,
            staleReason = "wrong_network",
            error = "Gateway reported a different network or genesis.",
        )
    }
    if (ownerHex.isNullOrBlank() || !ownerHex.equals(expectedOwnerHex, ignoreCase = true)) {
        return ParsedBalanceSnapshot(
            ok = false,
            dataState = WalletDataState.INVALID_DATA,
            staleReason = "owner_mismatch",
            error = "Gateway returned balance for a different wallet owner.",
        )
    }
    val totalBi = parseStrictNonNegativeBigInt(totalStr)
    val spendBi = parseStrictNonNegativeBigInt(spendableStr)
    val immBi = parseStrictNonNegativeBigInt(immatureStr)
    if (totalBi == null || spendBi == null || immBi == null ||
        tipHeight < 0L || tipId.isNullOrBlank() || !HEX96_RE.matches(tipId) ||
        spendBi > totalBi || totalBi.subtract(spendBi) != immBi
    ) {
        return ParsedBalanceSnapshot(
            ok = false,
            dataState = WalletDataState.INVALID_DATA,
            staleReason = "invalid_snapshot_math",
            error = "Gateway balance payload failed integrity checks.",
        )
    }
    val state = when {
        stale && staleReason == "no_peers" -> WalletDataState.ISOLATED_SNAPSHOT
        stale -> WalletDataState.STALE_CACHED
        totalBi == BigInteger.ZERO -> WalletDataState.FRESH_ZERO
        else -> WalletDataState.FRESH
    }
    return ParsedBalanceSnapshot(
        ok = true,
        dataState = state,
        totalAtomic = totalBi,
        spendableAtomic = spendBi,
        immatureAtomic = immBi,
        tipHeight = tipHeight,
        tipId = tipId.lowercase(),
        sourceNodeId = sourceNodeId.ifBlank { "gateway" },
        sourceRole = sourceRole.ifBlank { "remote" },
        fetchedAtUtc = fetchedAtUtc.ifBlank { "—" },
        stale = stale,
        staleReason = staleReason,
        observationConfidence = observationConfidence,
        recoveryHint = recoveryHint,
    )
}

enum class ActivityKind {
    RECEIVED,
    SENT,
    MINING,
    BURN,
    INTERNAL,
    PENDING,
}

enum class ActivityFilter(val label: String) {
    ALL("All"),
    RECEIVED("Received"),
    SENT("Sent"),
    MINING("Mining"),
    BURNS("Burns"),
    PENDING("Pending"),
}

data class ActivityItem(
    val txid: String,
    val kind: ActivityKind,
    val status: String, // Confirmed | Pending | Immature | Failed | Unknown
    val netAtomic: BigInteger,
    val feeAtomic: BigInteger = BigInteger.ZERO,
    val burnAtomic: BigInteger = BigInteger.ZERO,
    val blockHeight: Long? = null,
    val confirmations: Long = 0L,
    val timestampUnix: Long = 0L,
    val summary: String = "",
    val source: String = "gateway", // gateway | journal
    val isFirstObservation: Boolean = false,
) {
    val stableKey: String
        get() = "$source:$txid:${kind.name}"
}

enum class TransferMode(val label: String) {
    SEND("Send"),
    MULTI_SEND("Multi-Send"),
    BURN("Burn"),
}

data class MultiSendRow(
    val id: Int,
    val address: String = "",
    val amount: String = "",
)

data class PreparedOutputRow(
    val address: String,
    val amount: String,
    val amountAtomic: String,
)

data class PreparedTransferDraft(
    val accountId: String,
    val intent: String,
    val rawPreviewJson: String,
    val outputs: List<PreparedOutputRow>,
    val recipientSummary: String,
    val amount: String,
    val amountAtomic: String,
    val fee: String,
    val feeAtomic: String,
    val burn: String,
    val burnAtomic: String,
    val change: String,
    val totalDebited: String,
    val totalDebitedAtomic: String,
    val inputCount: Int,
    val tipHeight: Long,
    val tipId: String = "",
    val sourceNodeId: String,
)

data class TransferReceiptState(
    val txid: String,
    val intent: String,
    val status: String, // accepted | rate_limited | failed | unknown
    val httpCode: Int,
    val message: String,
    val amount: String,
    val fee: String,
    val burn: String,
    val recipientSummary: String,
    val canRetry: Boolean = false,
    val rawHexForRetry: String = "",
    val accountId: String = "",
    val witnessId: String = "",
    val retryAfterSecs: Long? = null,
    val retryNotBeforeMs: Long = 0L,
)

data class DeviceSafetySnapshot(
    val batteryPct: Int = -1,
    val tempCelsius: Float = -1f,
    val thermalStatus: String = "unavailable", // normal | elevated | severe | unavailable
    val lowMemory: Boolean = false,
    val isInteractive: Boolean = true,
    val isCharging: Boolean = false,
    val isPluggedIn: Boolean = false,
    val pluggedSource: String = "Battery", // AC | USB | Wireless | Dock | Battery
    val batteryStatus: Int = -1,
)

data class MinerLogEvent(
    val timestampMs: Long,
    val level: String, // info | ok | warn | error
    val message: String,
)

data class MinerUiState(
    val isRunning: Boolean = false,
    val stateLabel: String = "idle",
    val reviewId: String = "",
    val operatorFallback: String = "",
    val payoutAddress: String = "",
    val dutyPct: Int = 50,
    val threadCount: Int = 1,
    val maxAllowedDuty: Int = 85,
    val maxAllowedThreads: Int = 1,
    val pausedForPower: Boolean = false,
    val consentGranted: Boolean = false,
    val backgroundOptIn: Boolean = false,
    val attempts: Long = 0L,
    val found: Long = 0L,
    val accepted: Long = 0L,
    val stale: Long = 0L,
    val unresolved: Long = 0L,
    val sessionHps: Double = 0.0,
    val lastStopReason: String = "—",
    val providerUrl: String = "",
    val lastEvent: String = "Ready. Explicit authorization required to start CPU mining.",
    val events: List<MinerLogEvent> = emptyList(),
    val safety: DeviceSafetySnapshot = DeviceSafetySnapshot(),
)

data class NetworkProfileInfo(
    val ownerLabel: String = "",
    val version: Int = 0,
    val vpnMode: String = "",
    val peerCount: Int = 0,
    val shaPrefix: String = "",
    val rawJson: String = "",
    val feedback: String = "",
    val isError: Boolean = false,
)

data class ActivityDateGroup(
    val label: String,
    val items: List<ActivityItem>,
)

fun formatUpowAtomic(atomic: BigInteger): String =
    runCatching { BigDecimal(atomic).movePointLeft(8).setScale(8).toPlainString() }
        .getOrDefault(atomic.toString())

fun formatUpowAtomic(atomicStr: String): String =
    atomicStr.toBigIntegerOrNull()?.let { formatUpowAtomic(it) } ?: "0.00000000"

fun isAllowedGatewayUrl(rawUrl: String, allowedHostsCsv: String): Boolean = runCatching {
    val trimmed = rawUrl.trim()
    val u = URL(trimmed)
    if (u.protocol.lowercase() != "https" || u.userInfo != null || u.query != null || u.ref != null) {
        return false
    }
    if (u.port !in listOf(-1, 443) || u.path !in listOf("", "/")) {
        return false
    }
    val host = u.host.lowercase()
    val allowed = allowedHostsCsv.split(',')
        .map { it.trim().lowercase().substringBefore(':') }
        .filter { it.isNotEmpty() }
        .toSet()
    host in allowed
}.getOrDefault(false)

/**
 * Merges gateway activity and local K14 journal entries with deterministic deduplication.
 * Preserves local journal fee/burn/recipient details when a journal entry matches a confirmed txid.
 */
fun mergeAndDeduplicateActivity(
    gatewayItems: List<ActivityItem>,
    journalItems: List<ActivityItem>,
): List<ActivityItem> {
    val byTxAndKind = LinkedHashMap<String, ActivityItem>()
    // Insert confirmed/remote gateway entries first.
    for (g in gatewayItems) {
        val key = g.txid.lowercase()
        val prev = byTxAndKind[key]
        if (prev == null || (prev.blockHeight ?: -1L) < (g.blockHeight ?: -1L)) {
            byTxAndKind[key] = g
        }
    }
    // Enrich matching gateway rows with journal metadata, or add pending/unconfirmed journal entries.
    for (j in journalItems) {
        val key = j.txid.lowercase()
        val existing = byTxAndKind[key]
        if (existing != null) {
            // Gateway confirmed this txid: keep gateway confirmation/height, attach journal fee/burn/recipient summary.
            val upgradedKind = if (j.burnAtomic > BigInteger.ZERO && existing.kind == ActivityKind.SENT) {
                ActivityKind.BURN
            } else {
                existing.kind
            }
            byTxAndKind[key] = existing.copy(
                kind = upgradedKind,
                feeAtomic = if (j.feeAtomic > BigInteger.ZERO) j.feeAtomic else existing.feeAtomic,
                burnAtomic = if (j.burnAtomic > BigInteger.ZERO) j.burnAtomic else existing.burnAtomic,
                summary = j.summary.ifBlank { existing.summary },
            )
        } else {
            byTxAndKind[key] = j
        }
    }
    return byTxAndKind.values.sortedWith(
        compareByDescending<ActivityItem> { it.blockHeight == null } // pending first
            .thenByDescending { it.blockHeight ?: Long.MIN_VALUE }
            .thenByDescending { it.timestampUnix }
            .thenBy { it.txid },
    )
}

fun filterActivity(
    items: List<ActivityItem>,
    filter: ActivityFilter,
    query: String,
): List<ActivityItem> {
    val q = query.trim().lowercase()
    return items.filter { item ->
        val passFilter = when (filter) {
            ActivityFilter.ALL -> true
            ActivityFilter.RECEIVED -> item.kind == ActivityKind.RECEIVED
            ActivityFilter.SENT -> item.kind == ActivityKind.SENT || item.kind == ActivityKind.INTERNAL
            ActivityFilter.MINING -> item.kind == ActivityKind.MINING
            ActivityFilter.BURNS -> item.kind == ActivityKind.BURN || item.burnAtomic > BigInteger.ZERO
            ActivityFilter.PENDING -> item.status.equals("Pending", ignoreCase = true) ||
                item.status.equals("Queued", ignoreCase = true) ||
                item.status.equals("Rate_limited", ignoreCase = true) ||
                item.status.equals("Rate limited", ignoreCase = true) ||
                item.status.equals("Unknown", ignoreCase = true) ||
                item.kind == ActivityKind.PENDING
        }
        val passQuery = q.isEmpty() ||
            item.txid.lowercase().contains(q) ||
            item.summary.lowercase().contains(q) ||
            (item.blockHeight?.toString()?.contains(q) == true) ||
            item.status.lowercase().contains(q)
        passFilter && passQuery
    }
}

fun groupActivitiesByDate(
    items: List<ActivityItem>,
    zoneId: ZoneId = ZoneId.systemDefault(),
    today: LocalDate = LocalDate.now(zoneId),
): List<ActivityDateGroup> {
    if (items.isEmpty()) return emptyList()
    val fmt = DateTimeFormatter.ofPattern("MMM d, yyyy")
    val grouped = LinkedHashMap<String, MutableList<ActivityItem>>()
    for (item in items) {
        val label = when {
            item.status.equals("Pending", ignoreCase = true) ||
                item.status.equals("Queued", ignoreCase = true) ||
                item.status.equals("Rate_limited", ignoreCase = true) ||
                item.status.equals("Rate limited", ignoreCase = true) ||
                item.status.equals("Unknown", ignoreCase = true) -> "Pending"
            item.timestampUnix <= 0L -> if (item.blockHeight != null) "Confirmed" else "Unscheduled"
            else -> {
                val d = Instant.ofEpochSecond(item.timestampUnix).atZone(zoneId).toLocalDate()
                when (d) {
                    today -> "Today"
                    today.minusDays(1) -> "Yesterday"
                    else -> d.format(fmt)
                }
            }
        }
        grouped.getOrPut(label) { mutableListOf() }.add(item)
    }
    return grouped.map { (label, list) -> ActivityDateGroup(label, list) }
}

enum class TransferStage(val label: String) {
    PREPARED("Prepared"), SIGNED("Signed"), BROADCAST("Broadcasting"),
    UNCERTAIN("Submitted / unverified"), WAITING("Queued"), PENDING("Pending"),
    CONFIRMED("Confirmed"), IMMATURE("Immature reward"), REPLACED("Replaced"),
    CONFLICTED("Conflicted"), EXPIRED("Expired"), EVICTED("Evicted"), ORPHANED("Orphaned"),
    RESTORED("Restored to mempool"), REJECTED("Rejected"), UNKNOWN("Unknown")
}

fun ActivityItem.transferStage(): TransferStage = when (status.lowercase()) {
    "confirmed" -> if (confirmations > 0 && blockHeight != null) TransferStage.CONFIRMED else TransferStage.UNCERTAIN
    "immature" -> TransferStage.IMMATURE
    "pending", "mempool_pending", "mempool_accepted" -> TransferStage.PENDING
    "queued", "rate_limited" -> TransferStage.WAITING
    "submitted", "timeout", "unknown" -> TransferStage.UNCERTAIN
    "restored", "restored_after_reorg" -> TransferStage.RESTORED
    else -> TransferStage.entries.firstOrNull { it.name.equals(status, true) } ?: TransferStage.UNKNOWN
}
