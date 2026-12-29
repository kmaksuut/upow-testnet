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
)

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
    val isLoaded: Boolean = false,
    val isStale: Boolean = false,
    val error: String? = null,
)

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
    val sourceNodeId: String,
)

data class TransferReceiptState(
    val txid: String,
    val intent: String,
    val status: String, // accepted | failed | unknown
    val httpCode: Int,
    val message: String,
    val amount: String,
    val fee: String,
    val burn: String,
    val recipientSummary: String,
    val canRetry: Boolean = false,
    val rawHexForRetry: String = "",
    val accountId: String = "",
)

data class DeviceSafetySnapshot(
    val batteryPct: Int = -1,
    val tempCelsius: Float = 0f,
    val thermalStatus: String = "normal", // normal | elevated | severe
    val lowMemory: Boolean = false,
    val isInteractive: Boolean = true,
)

data class MinerLogEvent(
    val timestampMs: Long,
    val level: String, // info | ok | warn | error
    val message: String,
)

data class MinerUiState(
    val isRunning: Boolean = false,
    val stateLabel: String = "idle",
    val payoutAddress: String = "",
    val dutyPct: Int = 50,
    val consentGranted: Boolean = false,
    val backgroundOptIn: Boolean = false,
    val attempts: Long = 0L,
    val found: Long = 0L,
    val accepted: Long = 0L,
    val stale: Long = 0L,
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
