package local.upow.testnet1.data

import java.io.InputStream
import java.net.URL
import javax.net.ssl.HttpsURLConnection

data class HttpSubmitResponse(
    val statusCode: Int,
    val retryAfterHeader: String?,
    val body: String,
)

/**
 * Strict HTTPS gateway client (no redirects, 4 MiB response cap, zero plaintext HTTP).
 * Preserves `Retry-After` headers for K03 rate-limit handling.
 */
object GatewayClient {
    private const val MAX_BODY_CHARS = 4_194_304

    private fun open(url: String): HttpsURLConnection =
        (URL(url).openConnection() as HttpsURLConnection).apply {
            instanceFollowRedirects = false
        }

    private fun InputStream.readCapped(): String = bufferedReader().use { reader ->
        val sb = StringBuilder()
        val buf = CharArray(8192)
        while (true) {
            val n = reader.read(buf)
            if (n < 0) break
            require(sb.length + n <= MAX_BODY_CHARS) { "Gateway response too large" }
            sb.append(buf, 0, n)
        }
        sb.toString()
    }

    fun get(url: String, bearer: String = "", connectMs: Int = 5000, readMs: Int = 6000): Pair<Int, String> {
        val conn = open(url)
        conn.requestMethod = "GET"
        conn.connectTimeout = connectMs
        conn.readTimeout = readMs
        if (bearer.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $bearer")
        return try {
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            code to (stream?.readCapped().orEmpty())
        } finally {
            conn.disconnect()
        }
    }

    /** Paginated owner activity read against `/api/wallet/<96hex>/activity` (R13). */
    fun fetchWalletActivity(
        baseUrl: String,
        ownerHex: String,
        direction: String = "all",
        offset: Int = 0,
        limit: Int = 25,
        bearer: String = "",
    ): Pair<Int, String> {
        val cleanBase = baseUrl.trim().trimEnd('/')
        val cleanDir = when (direction.lowercase()) {
            "incoming", "outgoing", "reward", "all" -> direction.lowercase()
            else -> "all"
        }
        val safeOffset = offset.coerceAtLeast(0)
        val safeLimit = limit.coerceIn(1, 100)
        val url = "$cleanBase/api/wallet/${ownerHex.lowercase()}/activity?direction=$cleanDir&offset=$safeOffset&limit=$safeLimit"
        return get(url, bearer)
    }

    fun postJson(
        url: String,
        jsonBody: String,
        bearer: String = "",
        connectMs: Int = 5000,
        readMs: Int = 8000,
    ): Pair<Int, String> = runCatching {
        val conn = open(url)
        conn.requestMethod = "POST"
        conn.connectTimeout = connectMs
        conn.readTimeout = readMs
        conn.doOutput = true
        conn.setRequestProperty("Content-Type", "application/json")
        if (bearer.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $bearer")
        try {
            conn.outputStream.use { it.write(jsonBody.toByteArray(Charsets.UTF_8)) }
            val code = conn.responseCode
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            code to (stream?.readCapped().orEmpty())
        } finally {
            conn.disconnect()
        }
    }.getOrElse { e -> 0 to (e.message ?: "network error") }

    fun postRawBytes(
        url: String,
        bytes: ByteArray,
        bearer: String = "",
        connectMs: Int = 6000,
        readMs: Int = 8000,
    ): Pair<Int, String> {
        val res = postRawBytesWithHeaders(url, bytes, bearer, connectMs, readMs)
        return res.statusCode to res.body
    }

    fun postRawBytesWithHeaders(
        url: String,
        bytes: ByteArray,
        bearer: String = "",
        connectMs: Int = 6000,
        readMs: Int = 8000,
    ): HttpSubmitResponse = runCatching {
        val conn = open(url)
        conn.requestMethod = "POST"
        conn.connectTimeout = connectMs
        conn.readTimeout = readMs
        conn.doOutput = true
        conn.setRequestProperty("Content-Type", "application/octet-stream")
        if (bearer.isNotEmpty()) conn.setRequestProperty("Authorization", "Bearer $bearer")
        try {
            conn.outputStream.use { it.write(bytes) }
            val code = conn.responseCode
            val retryAfter = conn.getHeaderField("Retry-After")?.trim()
            val stream = if (code in 200..299) conn.inputStream else conn.errorStream
            HttpSubmitResponse(code, retryAfter, stream?.readCapped().orEmpty())
        } finally {
            conn.disconnect()
        }
    }.getOrElse { e -> HttpSubmitResponse(0, null, e.message ?: "network error") }
}
