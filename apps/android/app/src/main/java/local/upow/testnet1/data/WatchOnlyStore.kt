package local.upow.testnet1.data

import android.content.Context
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * Stores watch-only `ut21...` addresses strictly separated from signing keystores.
 * Watch-only addresses can inspect balances, activity, and receive QR codes, but can never sign.
 */
object WatchOnlyStore {
    private const val PREFS_NAME = "upow_watch_only_addresses"
    private const val KEY_LIST = "items_json"

    fun list(context: Context): List<WalletAccountItem> {
        val raw = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getString(KEY_LIST, "[]") ?: "[]"
        return runCatching {
            val arr = JSONArray(raw)
            buildList {
                for (i in 0 until arr.length()) {
                    val o = arr.getJSONObject(i)
                    add(
                        WalletAccountItem(
                            id = o.getString("id"),
                            label = o.optString("label", "Watch-only"),
                            address = o.getString("address"),
                            ownerHex = o.getString("owner_hex"),
                            isWatchOnly = true,
                            createdAtUnix = o.optLong("created_at_unix", 0L),
                        ),
                    )
                }
            }
        }.getOrDefault(emptyList())
    }

    fun add(context: Context, label: String, address: String, ownerHex: String): WalletAccountItem {
        val existing = list(context)
        if (existing.any { it.ownerHex.equals(ownerHex, ignoreCase = true) }) {
            throw IllegalStateException("This watch-only address is already saved.")
        }
        val item = WalletAccountItem(
            id = "watch_" + UUID.randomUUID().toString().take(12),
            label = label.trim().ifEmpty { "Watch-only ${existing.size + 1}" },
            address = address,
            ownerHex = ownerHex.lowercase(),
            isWatchOnly = true,
            createdAtUnix = System.currentTimeMillis() / 1000L,
        )
        save(context, existing + item)
        return item
    }

    fun remove(context: Context, id: String) {
        save(context, list(context).filterNot { it.id == id })
    }

    private fun save(context: Context, items: List<WalletAccountItem>) {
        val arr = JSONArray()
        for (i in items) {
            arr.put(
                JSONObject().apply {
                    put("id", i.id)
                    put("label", i.label)
                    put("address", i.address)
                    put("owner_hex", i.ownerHex)
                    put("created_at_unix", i.createdAtUnix)
                },
            )
        }
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_LIST, arr.toString())
            .apply()
    }
}
