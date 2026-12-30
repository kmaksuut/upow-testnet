package local.upow.testnet1.data

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import org.json.JSONArray
import java.io.File
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest

data class PrereleaseApkCandidate(
    val tagName: String,
    val version: String,
    val assetName: String,
    val downloadUrl: String,
    val sha256SumsUrl: String?,
    val notes: String,
)

data class UpdateResult(
    val ok: Boolean,
    val message: String,
    val latestVersion: String? = null,
    val needsInstallPermission: Boolean = false,
)

/**
 * Manual pre-release-only Android auto-updater.
 * Fetches published GitHub pre-releases (`prerelease == true && !draft`), verifies exact
 * SHA-256 against `SHA256SUMS.txt`, and hands the verified APK to Android's package installer.
 */
object AppUpdater {
    const val RELEASES_API = "https://api.github.com/repos/kmaksuut/upow-testnet/releases?per_page=10"
    private const val ALLOWED_DOWNLOAD_PREFIX = "https://github.com/kmaksuut/upow-testnet/releases/download/"

    data class SemVer(val major: Int, val minor: Int, val patch: Int, val pre: String?)

    fun parseSemVer(raw: String): SemVer? {
        val cleaned = raw.trim().removePrefix("android-v").removePrefix("v")
        val split = cleaned.split("-", limit = 2)
        val core = split[0].split(".")
        if (core.size != 3) return null
        val maj = core[0].toIntOrNull() ?: return null
        val min = core[1].toIntOrNull() ?: return null
        val pat = core[2].toIntOrNull() ?: return null
        return SemVer(maj, min, pat, split.getOrNull(1))
    }

    fun isNewerVersion(current: String, candidate: String): Boolean {
        val c = parseSemVer(current) ?: return false
        val n = parseSemVer(candidate) ?: return false
        val cmp = compareValuesBy(n, c, { it.major }, { it.minor }, { it.patch })
        if (cmp != 0) return cmp > 0
        return when {
            c.pre != null && n.pre == null -> true
            c.pre == null && n.pre != null -> false
            c.pre != null && n.pre != null -> n.pre > c.pre
            else -> false
        }
    }

    fun isSafeDownloadUrl(url: String): Boolean =
        url.startsWith(ALLOWED_DOWNLOAD_PREFIX) && !url.contains("..") && !url.contains(' ')

    fun isSafeApkName(name: String): Boolean =
        name.startsWith("upow-android-") &&
            name.endsWith("-arm64-v8a.apk") &&
            !name.contains('/') &&
            !name.contains('\\') &&
            !name.contains("..")

    fun parseSha256Sums(sumsText: String, assetName: String): String? {
        for (line in sumsText.lineSequence()) {
            val parts = line.trim().split(Regex("\\s+"))
            if (parts.size < 2) continue
            val hash = parts[0].lowercase()
            val file = parts[1].trimStart('*')
            if (file == assetName && hash.length == 64 && hash.all { it in '0'..'9' || it in 'a'..'f' }) {
                return hash
            }
        }
        return null
    }

    fun selectLatestPrereleaseApk(releasesJson: String, currentVersion: String): PrereleaseApkCandidate? {
        val arr = JSONArray(releasesJson)
        var best: PrereleaseApkCandidate? = null
        for (i in 0 until arr.length()) {
            val rel = arr.optJSONObject(i) ?: continue
            val draft = rel.optBoolean("draft", true)
            val pre = rel.optBoolean("prerelease", false)
            if (draft || !pre) continue
            val tag = rel.optString("tag_name", "").trim()
            val ver = tag.removePrefix("android-v").removePrefix("v")
            if (!isNewerVersion(currentVersion, ver)) continue
            val assets = rel.optJSONArray("assets") ?: continue
            var apkName: String? = null
            var apkUrl: String? = null
            var sumsUrl: String? = null
            for (j in 0 until assets.length()) {
                val a = assets.optJSONObject(j) ?: continue
                val n = a.optString("name", "").trim()
                val u = a.optString("browser_download_url", "").trim()
                if (!isSafeDownloadUrl(u)) continue
                if (isSafeApkName(n)) {
                    apkName = n
                    apkUrl = u
                } else if (n.equals("SHA256SUMS.txt", ignoreCase = true) || n.equals("SHA256SUMS", ignoreCase = true)) {
                    sumsUrl = u
                }
            }
            if (apkName == null || apkUrl == null) continue
            val cand = PrereleaseApkCandidate(
                tagName = tag,
                version = ver,
                assetName = apkName,
                downloadUrl = apkUrl,
                sha256SumsUrl = sumsUrl,
                notes = rel.optString("body", "").take(600),
            )
            if (best == null || isNewerVersion(best.version, cand.version)) {
                best = cand
            }
        }
        return best
    }

    fun computeSha256Hex(file: File): String {
        val md = MessageDigest.getInstance("SHA-256")
        file.inputStream().use { stream ->
            val buf = ByteArray(16 * 1024)
            while (true) {
                val n = stream.read(buf)
                if (n <= 0) break
                md.update(buf, 0, n)
            }
        }
        return md.digest().joinToString("") { "%02x".format(it) }
    }

    private fun openFollowingHttpsRedirects(
        startUrl: String,
        accept: String?,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
    ): HttpURLConnection {
        var currentUrl = startUrl
        for (hop in 0 until 6) {
            require(currentUrl.startsWith("https://")) { "Refusing non-HTTPS update URL: $currentUrl" }
            val conn = (URL(currentUrl).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = connectTimeoutMs
                readTimeout = readTimeoutMs
                instanceFollowRedirects = false
                if (accept != null) setRequestProperty("Accept", accept)
                setRequestProperty("User-Agent", "U-PoW-Android")
            }
            val code = conn.responseCode
            if (code in listOf(301, 302, 303, 307, 308)) {
                val loc = conn.getHeaderField("Location")?.trim()
                conn.disconnect()
                require(!loc.isNullOrEmpty()) { "Redirect missing Location header (HTTP $code)" }
                currentUrl = URL(URL(currentUrl), loc).toString()
                continue
            }
            return conn
        }
        error("Too many HTTPS redirects while fetching update.")
    }

    private fun httpsGetText(url: String, timeoutMs: Int = 15_000): String {
        val conn = openFollowingHttpsRedirects(
            startUrl = url,
            accept = "application/vnd.github+json",
            connectTimeoutMs = timeoutMs,
            readTimeoutMs = timeoutMs,
        )
        try {
            val code = conn.responseCode
            require(code in 200..299) { "HTTP $code fetching update metadata" }
            return conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
        } finally {
            conn.disconnect()
        }
    }

    private fun httpsDownloadFile(url: String, dest: File, timeoutMs: Int = 120_000) {
        val conn = openFollowingHttpsRedirects(
            startUrl = url,
            accept = null,
            connectTimeoutMs = 20_000,
            readTimeoutMs = timeoutMs,
        )
        try {
            val code = conn.responseCode
            require(code in 200..299) { "HTTP $code downloading APK" }
            conn.inputStream.use { input ->
                dest.outputStream().use { output ->
                    input.copyTo(output)
                }
            }
        } finally {
            conn.disconnect()
        }
    }

    fun checkAndInstallPrereleaseUpdate(
        context: Context,
        currentVersion: String,
        isMiningActive: Boolean,
        onStatus: (String) -> Unit,
    ): UpdateResult {
        return try {
            onStatus("Checking GitHub pre-releases…")
            val json = httpsGetText(RELEASES_API)
            val cand = selectLatestPrereleaseApk(json, currentVersion)
                ?: return UpdateResult(true, "You are up to date (v$currentVersion).", latestVersion = currentVersion)

            if (isMiningActive) {
                return UpdateResult(false, "Update v${cand.version} found. Stop mining before installing.", latestVersion = cand.version)
            }

            val sumsUrl = cand.sha256SumsUrl
                ?: return UpdateResult(false, "Update v${cand.version} missing SHA256SUMS.txt; aborted.", latestVersion = cand.version)
            onStatus("Verifying release checksum for v${cand.version}…")
            val sumsText = httpsGetText(sumsUrl)
            val expectedSha = parseSha256Sums(sumsText, cand.assetName)
                ?: return UpdateResult(false, "Checksum entry missing for ${cand.assetName}; aborted.", latestVersion = cand.version)

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !context.packageManager.canRequestPackageInstalls()) {
                val permIntent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES).apply {
                    data = Uri.parse("package:${context.packageName}")
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                runCatching { context.startActivity(permIntent) }
                return UpdateResult(
                    false,
                    "Allow 'Install unknown apps' for U-PoW, then tap Check for updates again.",
                    latestVersion = cand.version,
                    needsInstallPermission = true,
                )
            }

            val updDir = File(context.cacheDir, "updates").apply { mkdirs() }
            val apkFile = File(updDir, cand.assetName)
            onStatus("Downloading v${cand.version}…")
            httpsDownloadFile(cand.downloadUrl, apkFile)

            onStatus("Verifying SHA-256…")
            val actualSha = computeSha256Hex(apkFile)
            if (actualSha != expectedSha) {
                apkFile.delete()
                return UpdateResult(false, "SHA-256 mismatch; update file deleted.", latestVersion = cand.version)
            }

            onStatus("Launching installer for v${cand.version}…")
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apkFile)
            val installIntent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, "application/vnd.android.package-archive")
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(installIntent)
            UpdateResult(true, "Installer launched for v${cand.version}.", latestVersion = cand.version)
        } catch (e: Exception) {
            UpdateResult(false, e.message ?: "Update check failed.")
        }
    }
}
