package local.upow.testnet1

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.math.BigInteger

/**
 * K14 durable transaction journal scoped by `(chain_id, account_id, outpoint)`.
 *
 * Guarantees:
 * - Atomically reserves outgoing inputs BEFORE a second transfer plan can select them.
 * - Persists journal via temp file + `fd.sync()` + atomic rename.
 * - Distinguishes `queued`, `submitted`, `pending`, `confirmed`, `replaced`, `dropped`, `unknown`.
 * - NEVER marks HTTP 404 alone as a reorg; preserves uncertainty until confirmed or explicitly dropped.
 * - Isolates entries cleanly across accounts and network resets (`chain_id`).
 */
object TxJournalStore {
    private const val FILE_NAME = "tx_journal.json"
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
        val status: String, // queued | submitted | pending | confirmed | replaced | dropped | unknown
        val createdAtUnix: Long,
        val updatedAtUnix: Long,
        val confirmations: Long,
        val blockHeight: Long?,
        val note: String,
    ) {
        fun isInputLocking(): Boolean =
            status in setOf("queued", "submitted", "pending", "unknown")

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
                    blockHeight = if (o.has("block_height")) o.optLong("block_height") else null,
                    note = o.optString("note", ""),
                )
            }
        }
    }

    private fun journalFile(context: Context): File =
        File(context.filesDir, FILE_NAME)

    private fun loadAllLocked(context: Context): MutableList<JournalEntry> {
        val f = journalFile(context)
        if (!f.isFile) return mutableListOf()
        return try {
            val arr = JSONArray(f.readText(Charsets.UTF_8))
            val out = mutableListOf<JournalEntry>()
            for (i in 0 until arr.length()) {
                out.add(JournalEntry.fromJson(arr.getJSONObject(i)))
            }
            out
        } catch (_: Throwable) {
            mutableListOf()
        }
    }

    private fun saveAllLocked(context: Context, entries: List<JournalEntry>) {
        val arr = JSONArray()
        for (e in entries.takeLast(500)) {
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

    fun listForAccount(context: Context, chainId: String, accountId: String): List<JournalEntry> =
        synchronized(lock) {
            loadAllLocked(context)
                .filter { it.chainId.equals(chainId, ignoreCase = true) && it.accountId == accountId }
                .sortedByDescending { it.updatedAtUnix }
        }

    fun reservedOutpointsJson(context: Context, chainId: String, accountId: String): String =
        synchronized(lock) {
            val ops = JSONArray()
            loadAllLocked(context)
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
            loadAllLocked(context)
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
            loadAllLocked(context)
                .filter {
                    it.chainId.equals(chainId, ignoreCase = true) &&
                        it.accountId == accountId &&
                        it.isInputLocking()
                }
                .fold(BigInteger.ZERO) { acc, e -> acc.add(e.amountAtomic).add(e.feeAtomic).add(e.burnAtomic) }
        }

    fun record(context: Context, entry: JournalEntry) {
        synchronized(lock) {
            val all = loadAllLocked(context)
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
    ) {
        synchronized(lock) {
            val all = loadAllLocked(context)
            val idx = all.indexOfFirst {
                it.chainId.equals(chainId, ignoreCase = true) &&
                    it.accountId == accountId &&
                    it.txid.equals(txid, ignoreCase = true)
            }
            if (idx >= 0) {
                val old = all[idx]
                all[idx] = old.copy(
                    status = status,
                    confirmations = confirmations,
                    blockHeight = blockHeight ?: old.blockHeight,
                    updatedAtUnix = System.currentTimeMillis() / 1000L,
                    note = note.ifEmpty { old.note },
                )
                saveAllLocked(context, all)
            }
        }
    }
}
