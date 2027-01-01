package local.upow.testnet1

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.math.BigInteger

/**
 * K03/K14 durable transaction journal scoped by `(chain_id, account_id, outpoint)`.
 *
 * Guarantees:
 * - Atomically reserves outgoing inputs BEFORE a second transfer plan can select them.
 * - Persists journal via temp file + `fd.sync()` + atomic rename.
 * - Distinguishes `queued`, `submitted`, `pending`, `rate_limited`, `confirmed`, `replaced`, `dropped`, `unknown`.
 * - NEVER silently wipes a corrupt journal file to `[]`; preserves it intact and surfaces an error.
 * - Retains ALL unresolved / input-locking entries past the 500 resolved-entry cap.
 */
object TxJournalStore {
    private const val FILE_NAME = "tx_journal.json"
    const val MAX_RESOLVED_ENTRIES = 500
    private val lock = Any()

    data class JournalEntry(
        val chainId: String,
        val accountId: String,
        val txid: String,
        val recipient: String,
        val amountAtomic: BigInteger,
        val feeAtomic: BigInteger,
        val burnAtomic: BigInteger,
        val reservedOutpoints: List<String>,
        val status: String, // queued | submitted | pending | rate_limited | confirmed | replaced | dropped | unknown
        val createdAtUnix: Long,
        val updatedAtUnix: Long,
        val confirmations: Long,
        val blockHeight: Long?,
        val note: String,
        val retryAfterSecs: Long? = null,
        val rawTxHex: String = "",
        val retryNotBeforeMs: Long = 0L,
    ) {
        fun isInputLocking(): Boolean =
            status in setOf("queued", "submitted", "pending", "rate_limited", "unknown")

        fun canRetryAt(nowMs: Long): Boolean =
            status in setOf("rate_limited", "unknown", "submitted") &&
                rawTxHex.isNotEmpty() &&
                nowMs >= retryNotBeforeMs

        fun retryWaitSecs(nowMs: Long): Long =
            if (nowMs >= retryNotBeforeMs) 0L else ((retryNotBeforeMs - nowMs + 999L) / 1000L)

        fun toJson(): JSONObject = JSONObject().apply {
            put("chain_id", chainId)
            put("account_id", accountId)
            put("txid", txid)
            put("recipient", recipient)
            put("amount_atomic", amountAtomic.toString())
            put("fee_atomic", feeAtomic.toString())
            put("burn_atomic", burnAtomic.toString())
            put("reserved_outpoints", JSONArray(reservedOutpoints))
            put("status", status)
            put("created_at_unix", createdAtUnix)
            put("updated_at_unix", updatedAtUnix)
            put("confirmations", confirmations)
            if (blockHeight != null) put("block_height", blockHeight)
            put("note", note)
            if (retryAfterSecs != null) put("retry_after_secs", retryAfterSecs)
            if (rawTxHex.isNotEmpty()) put("raw_tx_hex", rawTxHex)
            if (retryNotBeforeMs > 0L) put("retry_not_before_ms", retryNotBeforeMs)
        }

        companion object {
            fun fromJson(o: JSONObject): JournalEntry {
                val ops = mutableListOf<String>()
                val arr = o.optJSONArray("reserved_outpoints")
                if (arr != null) {
                    for (i in 0 until arr.length()) {
                        ops.add(arr.getString(i))
                    }
                }
                return JournalEntry(
                    chainId = o.getString("chain_id"),
                    accountId = o.getString("account_id"),
                    txid = o.getString("txid"),
                    recipient = o.optString("recipient", ""),
                    amountAtomic = BigInteger(o.optString("amount_atomic", "0")),
                    feeAtomic = BigInteger(o.optString("fee_atomic", "0")),
                    burnAtomic = BigInteger(o.optString("burn_atomic", "0")),
                    reservedOutpoints = ops,
                    status = o.optString("status", "unknown"),
                    createdAtUnix = o.optLong("created_at_unix", 0L),
                    updatedAtUnix = o.optLong("updated_at_unix", 0L),
                    confirmations = o.optLong("confirmations", 0L),
                    blockHeight = if (o.has("block_height") && !o.isNull("block_height")) o.optLong("block_height") else null,
                    note = o.optString("note", ""),
                    retryAfterSecs = if (o.has("retry_after_secs") && !o.isNull("retry_after_secs")) o.optLong("retry_after_secs") else null,
                    rawTxHex = o.optString("raw_tx_hex", ""),
                    retryNotBeforeMs = o.optLong("retry_not_before_ms", 0L),
                )
            }
        }
    }

    /**
     * Strictly parses journal JSON. Fails on corrupt/truncated input instead of silently returning `[]`.
     */
    fun parseStrictJournalJson(raw: String): Result<MutableList<JournalEntry>> = runCatching {
        val arr = JSONArray(raw)
        val out = mutableListOf<JournalEntry>()
        for (i in 0 until arr.length()) {
            out.add(JournalEntry.fromJson(arr.getJSONObject(i)))
        }
        out
    }

    /**
     * K03 retention policy: retains ALL active/input-locking entries unconditionally and caps
     * ONLY resolved entries (`confirmed`, `replaced`, `dropped`) to the most recent `maxResolved`.
     */
    fun pruneRetainingAllActive(
        entries: List<JournalEntry>,
        maxResolved: Int = MAX_RESOLVED_ENTRIES,
    ): List<JournalEntry> {
        val active = entries.filter { it.isInputLocking() }
        val resolved = entries
            .filterNot { it.isInputLocking() }
            .sortedBy { it.updatedAtUnix }
            .takeLast(maxResolved.coerceAtLeast(0))
        return (active + resolved).sortedBy { it.updatedAtUnix }
    }

    fun parseRetryAfterSecs(headerValue: String?, nowMs: Long = System.currentTimeMillis()): Long? {
        val trimmed = headerValue?.trim().orEmpty()
        if (trimmed.isEmpty()) return null
        val n = trimmed.toLongOrNull()
        if (n != null) return n.takeIf { it >= 0L }?.coerceAtMost(300L)
        return runCatching {
            val zdt = java.time.ZonedDateTime.parse(trimmed, java.time.format.DateTimeFormatter.RFC_1123_DATE_TIME)
            val delta = zdt.toInstant().toEpochMilli() - nowMs
            val secs = (delta + 999L) / 1000L
            secs.coerceIn(1L, 300L)
        }.getOrNull()
    }

    private fun journalFile(context: Context): File =
        File(context.filesDir, FILE_NAME)

    private fun loadAllStrictLocked(context: Context): MutableList<JournalEntry> {
        val f = journalFile(context)
        if (!f.isFile) return mutableListOf()
        val raw = f.readText(Charsets.UTF_8)
        return parseStrictJournalJson(raw).getOrElse { err ->
            throw IllegalStateException(
                "Transaction journal is corrupt and has been preserved untouched (${f.name}): ${err.message}",
                err,
            )
        }
    }

    private fun saveAllLocked(context: Context, entries: List<JournalEntry>) {
        val retained = pruneRetainingAllActive(entries, MAX_RESOLVED_ENTRIES)
        val arr = JSONArray()
        for (e in retained) {
            arr.put(e.toJson())
        }
        val finalFile = journalFile(context)
        val tmpFile = File(context.filesDir, "$FILE_NAME.tmp")
        FileOutputStream(tmpFile).use { fos ->
            fos.write(arr.toString().toByteArray(Charsets.UTF_8))
            fos.flush()
            fos.fd.sync()
        }
        if (!tmpFile.renameTo(finalFile)) {
            tmpFile.copyTo(finalFile, overwrite = true)
            tmpFile.delete()
        }
    }

    fun loadHealthError(context: Context): String? = synchronized(lock) {
        val f = journalFile(context)
        if (!f.isFile) return null
        return parseStrictJournalJson(f.readText(Charsets.UTF_8)).exceptionOrNull()?.message
    }

    fun listForAccount(context: Context, chainId: String, accountId: String): List<JournalEntry> =
        synchronized(lock) {
            val all = runCatching { loadAllStrictLocked(context) }.getOrNull() ?: return emptyList()
            all.filter { it.chainId.equals(chainId, ignoreCase = true) && it.accountId == accountId }
                .sortedByDescending { it.updatedAtUnix }
        }

    fun listForAccountStrict(context: Context, chainId: String, accountId: String): Result<List<JournalEntry>> =
        synchronized(lock) {
            runCatching {
                loadAllStrictLocked(context)
                    .filter { it.chainId.equals(chainId, ignoreCase = true) && it.accountId == accountId }
                    .sortedByDescending { it.updatedAtUnix }
            }
        }

    fun reservedOutpointsJson(context: Context, chainId: String, accountId: String): String =
        synchronized(lock) {
            val ops = JSONArray()
            loadAllStrictLocked(context)
                .filter {
                    it.chainId.equals(chainId, ignoreCase = true) &&
                        it.accountId == accountId &&
                        it.isInputLocking()
                }
                .flatMap { it.reservedOutpoints }
                .distinct()
                .forEach { ops.put(it) }
            ops.toString()
        }

    fun lockedOutpointsSet(context: Context, chainId: String, accountId: String): Set<String> =
        synchronized(lock) {
            loadAllStrictLocked(context)
                .filter {
                    it.chainId.equals(chainId, ignoreCase = true) &&
                        it.accountId == accountId &&
                        it.isInputLocking()
                }
                .flatMap { it.reservedOutpoints }
                .toSet()
        }

    fun pendingOutgoingTotal(context: Context, chainId: String, accountId: String): BigInteger =
        synchronized(lock) {
            val all = runCatching { loadAllStrictLocked(context) }.getOrNull() ?: return BigInteger.ZERO
            all.filter {
                it.chainId.equals(chainId, ignoreCase = true) &&
                    it.accountId == accountId &&
                    it.isInputLocking()
            }
                .fold(BigInteger.ZERO) { acc, e -> acc.add(e.amountAtomic).add(e.feeAtomic).add(e.burnAtomic) }
        }

    fun record(context: Context, entry: JournalEntry) {
        synchronized(lock) {
            // Fails loudly on corrupt file so the existing file is NEVER overwritten with [].
            val all = loadAllStrictLocked(context)
            val idx = all.indexOfFirst {
                it.chainId.equals(entry.chainId, ignoreCase = true) &&
                    it.accountId == entry.accountId &&
                    it.txid.equals(entry.txid, ignoreCase = true)
            }
            if (idx >= 0) {
                all[idx] = entry
            } else {
                all.add(entry)
            }
            saveAllLocked(context, all)
        }
    }

    fun updateStatus(
        context: Context,
        chainId: String,
        accountId: String,
        txid: String,
        status: String,
        confirmations: Long = 0L,
        blockHeight: Long? = null,
        note: String = "",
        retryAfterSecs: Long? = null,
        rawTxHex: String? = null,
        retryNotBeforeMs: Long? = null,
    ) {
        synchronized(lock) {
            // Fails loudly on corrupt file so the existing file is NEVER overwritten with [].
            val all = loadAllStrictLocked(context)
            val idx = all.indexOfFirst {
                it.chainId.equals(chainId, ignoreCase = true) &&
                    it.accountId == accountId &&
                    it.txid.equals(txid, ignoreCase = true)
            }
            if (idx >= 0) {
                val old = all[idx]
                val clearRaw = status in setOf("pending", "confirmed", "dropped", "replaced")
                all[idx] = old.copy(
                    status = status,
                    confirmations = confirmations,
                    blockHeight = blockHeight ?: old.blockHeight,
                    updatedAtUnix = System.currentTimeMillis() / 1000L,
                    note = note.ifEmpty { old.note },
                    retryAfterSecs = retryAfterSecs,
                    rawTxHex = if (clearRaw) "" else (rawTxHex ?: old.rawTxHex),
                    retryNotBeforeMs = if (clearRaw) 0L else (retryNotBeforeMs ?: old.retryNotBeforeMs),
                )
                saveAllLocked(context, all)
            }
        }
    }
}
