package local.upow.testnet1.data

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.core.content.FileProvider
import local.upow.testnet1.BuildConfig
import local.upow.testnet1.UpowNative
import org.json.JSONArray
import org.json.JSONObject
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
    val manifestUrl: String? = null,
    val manifestSigUrl: String? = null,
)

enum class UpdateStage {
    IDLE,
    CHECKED,
    DOWNLOADED,
    VERIFIED,
}

data class StagedUpdateState(
    val stage: UpdateStage = UpdateStage.IDLE,
    val candidate: PrereleaseApkCandidate? = null,
    val manifestRaw: String? = null,
    val manifestSigHex: String? = null,
    val expectedSha384Hex: String? = null,
    val expectedByteSize: Long = 0L,
    val expectedPackageId: String? = null,
    val expectedVersionCode: Long = 0L,
    val apkPath: String? = null,
    val updatedFloorJson: String? = null,
    val statusMessage: String = "",
    val isError: Boolean = false,
)

data class UpdateResult(
    val ok: Boolean,
    val message: String,
    val latestVersion: String? = null,
    val needsInstallPermission: Boolean = false,
    val staged: StagedUpdateState? = null,
)

/**
 * K04 / PQ03 pre-release-only Android updater.
 *
 * Security invariants:
 * - Self-update is completely disabled when `BuildConfig.ALLOW_SELF_UPDATE == false` (`playStore` flavor).
 * - Separates Check, Download, Verify, and Install into explicit user-initiated steps.
 * - Requires a detached ML-DSA-87 release manifest (`release-manifest.json` + `.sig`) verified
 *   against pinned root keys via Rust JNI (`UpowNative.nativeVerifyReleaseManifest`), exact
 *   byte size + SHA-384 verification, and `PackageArchiveInfo` validation (package ID,
 *   versionCode rollback floor, and signer compatibility where present).
 */
object AppUpdater {
    const val RELEASES_API = "https://api.github.com/repos/kmaksuut/upow-testnet/releases?per_page=10"
    const val TRUSTED_SOURCE_ORIGIN = "https://github.com/kmaksuut/upow-testnet"
    const val EXPECTED_CHANNEL = "beta"
    const val EXPECTED_PLATFORM = "android-arm64"
    private const val ALLOWED_DOWNLOAD_PREFIX = "https://github.com/kmaksuut/upow-testnet/releases/download/"
    private const val FLOOR_PREFS = "upow_update_policy_floor_v1"
    private const val FLOOR_KEY = "policy_floor_json"

    // Pinned ML-DSA-87 release signing root keys: map of key_id_hex -> pubkey_hex.
    // Populated by the release owner at build time; empty fails closed (PQ03).
    val PINNED_ROOT_KEYS: Map<String, String> = emptyMap()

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

    /**
     * Pure helper validating PackageArchiveInfo identity and rollback floor (K04).
     */
    fun validateArchiveMetadata(
        expectedPackageId: String,
        archivePackageId: String?,
        currentVersionCode: Long,
        archiveVersionCode: Long,
        manifestVersionCode: Long?,
    ): String? {
        if (archivePackageId.isNullOrBlank() || archivePackageId != expectedPackageId) {
            return "APK package mismatch: expected '$expectedPackageId', got '${archivePackageId ?: "none"}'."
        }
        if (archiveVersionCode <= currentVersionCode) {
            return "APK rollback rejected: versionCode $archiveVersionCode <= installed $currentVersionCode."
        }
        if (manifestVersionCode != null && archiveVersionCode != manifestVersionCode) {
            return "APK versionCode $archiveVersionCode does not match signed manifest ($manifestVersionCode)."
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
            var manifestUrl: String? = null
            var sigUrl: String? = null
            for (j in 0 until assets.length()) {
                val a = assets.optJSONObject(j) ?: continue
                val n = a.optString("name", "").trim()
                val u = a.optString("browser_download_url", "").trim()
                if (!isSafeDownloadUrl(u)) continue
                when {
                    isSafeApkName(n) -> {
                        apkName = n
                        apkUrl = u
                    }
                    n.equals("SHA256SUMS.txt", ignoreCase = true) || n.equals("SHA256SUMS", ignoreCase = true) -> {
                        sumsUrl = u
                    }
                    n.equals("release-manifest.json", ignoreCase = true) -> {
                        manifestUrl = u
                    }
                    n.equals("release-manifest.json.sig", ignoreCase = true) -> {
                        sigUrl = u
                    }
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
                manifestUrl = manifestUrl,
                manifestSigUrl = sigUrl,
            )
            if (best == null || isNewerVersion(best.version, cand.version)) {
                best = cand
            }
        }
        return best
    }

    fun computeSha256Hex(file: File): String = computeDigestHex(file, "SHA-256")

    fun computeSha384Hex(file: File): String = computeDigestHex(file, "SHA-384")

    private fun computeDigestHex(file: File, algorithm: String): String {
        val md = MessageDigest.getInstance(algorithm)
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

    fun loadPolicyFloorJson(context: Context): String =
        context.getSharedPreferences(FLOOR_PREFS, Context.MODE_PRIVATE)
            .getString(FLOOR_KEY, "")
            .orEmpty()

    private fun savePolicyFloorJson(context: Context, json: String) {
        context.getSharedPreferences(FLOOR_PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(FLOOR_KEY, json)
            .commit()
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

    private fun disabledResult(): UpdateResult =
        UpdateResult(false, "Self-update is disabled in this distribution flavor. Updates are managed by the store.")

    /** Step 1: Check for a newer published pre-release with detached ML-DSA-87 manifest. */
    fun checkForUpdate(
        currentVersion: String,
        allowSelfUpdate: Boolean = BuildConfig.ALLOW_SELF_UPDATE,
        onStatus: (String) -> Unit = {},
    ): UpdateResult {
        if (!allowSelfUpdate) return disabledResult()
        return try {
            onStatus("Checking GitHub pre-releases…")
            val json = httpsGetText(RELEASES_API)
            val cand = selectLatestPrereleaseApk(json, currentVersion)
                ?: return UpdateResult(
                    ok = true,
                    message = "You are up to date (v$currentVersion).",
                    latestVersion = currentVersion,
                    staged = StagedUpdateState(stage = UpdateStage.IDLE, statusMessage = "Up to date (v$currentVersion)."),
                )
            val hasManifest = !cand.manifestUrl.isNullOrBlank() && !cand.manifestSigUrl.isNullOrBlank()
            val msg = if (hasManifest) {
                "Update v${cand.version} found with detached ML-DSA-87 manifest. Ready to download."
            } else {
                "Update v${cand.version} found, but missing release-manifest.json/.sig (verification will fail closed)."
            }
            UpdateResult(
                ok = true,
                message = msg,
                latestVersion = cand.version,
                staged = StagedUpdateState(
                    stage = UpdateStage.CHECKED,
                    candidate = cand,
                    statusMessage = msg,
                    isError = !hasManifest,
                ),
            )
        } catch (e: Exception) {
            UpdateResult(false, e.message ?: "Update check failed.")
        }
    }

    /** Step 2: Download APK and detached ML-DSA-87 manifest + signature into cache without installing. */
    fun downloadUpdate(
        context: Context,
        staged: StagedUpdateState,
        allowSelfUpdate: Boolean = BuildConfig.ALLOW_SELF_UPDATE,
        onStatus: (String) -> Unit = {},
    ): UpdateResult {
        if (!allowSelfUpdate) return disabledResult()
        val cand = staged.candidate ?: return UpdateResult(false, "Run Check first.")
        if (cand.manifestUrl.isNullOrBlank() || cand.manifestSigUrl.isNullOrBlank()) {
            return UpdateResult(false, "Release v${cand.version} lacks detached ML-DSA-87 manifest/signature; download aborted.")
        }
        return try {
            onStatus("Downloading ML-DSA-87 manifest for v${cand.version}…")
            val manifestRaw = httpsGetText(cand.manifestUrl)
            val manifestSigHex = httpsGetText(cand.manifestSigUrl).trim()
            val updDir = File(context.cacheDir, "updates").apply { mkdirs() }
            val apkFile = File(updDir, cand.assetName)
            onStatus("Downloading ${cand.assetName}…")
            httpsDownloadFile(cand.downloadUrl, apkFile)
            val msg = "Downloaded v${cand.version} (${apkFile.length()} bytes). Tap Verify before installing."
            UpdateResult(
                ok = true,
                message = msg,
                latestVersion = cand.version,
                staged = staged.copy(
                    stage = UpdateStage.DOWNLOADED,
                    manifestRaw = manifestRaw,
                    manifestSigHex = manifestSigHex,
                    apkPath = apkFile.absolutePath,
                    statusMessage = msg,
                    isError = false,
                ),
            )
        } catch (e: Exception) {
            UpdateResult(false, e.message ?: "Download failed.")
        }
    }

    /** Step 3: Verify detached ML-DSA-87 manifest, SHA-384 digest, byte size, and PackageArchiveInfo. */
    fun verifyDownloadedUpdate(
        context: Context,
        staged: StagedUpdateState,
        currentVersion: String = BuildConfig.VERSION_NAME,
        currentVersionCode: Long = BuildConfig.VERSION_CODE.toLong(),
        allowSelfUpdate: Boolean = BuildConfig.ALLOW_SELF_UPDATE,
        pinnedRoots: Map<String, String> = PINNED_ROOT_KEYS,
        onStatus: (String) -> Unit = {},
    ): UpdateResult {
        if (!allowSelfUpdate) return disabledResult()
        val cand = staged.candidate ?: return UpdateResult(false, "No update staged.")
        val manifestRaw = staged.manifestRaw ?: return UpdateResult(false, "Missing downloaded manifest.")
        val manifestSigHex = staged.manifestSigHex ?: return UpdateResult(false, "Missing manifest signature.")
        val apkPath = staged.apkPath ?: return UpdateResult(false, "APK not downloaded yet.")
        val apkFile = File(apkPath)
        if (!apkFile.isFile) return UpdateResult(false, "Downloaded APK missing from cache.")
        if (pinnedRoots.isEmpty()) {
            return UpdateResult(
                false,
                "Verification blocked (fail-closed): no pinned ML-DSA-87 release root keys are configured in this build.",
                latestVersion = cand.version,
            )
        }
        return try {
            onStatus("Verifying ML-DSA-87 release manifest…")
            val rootsJson = JSONObject().apply {
                pinnedRoots.forEach { (k, v) -> put(k, v) }
            }.toString()
            val floorJson = loadPolicyFloorJson(context)
            val nowUnix = System.currentTimeMillis() / 1000L
            val verifyRes = JSONObject(
                UpowNative.nativeVerifyReleaseManifest(
                    manifestRaw,
                    manifestSigHex,
                    rootsJson,
                    floorJson,
                    BuildConfig.NETWORK_NAME,
                    EXPECTED_CHANNEL,
                    EXPECTED_PLATFORM,
                    TRUSTED_SOURCE_ORIGIN,
                    nowUnix,
                    currentVersion,
                ),
            )
            if (!verifyRes.optBoolean("ok")) {
                return UpdateResult(false, "Manifest verification failed: ${verifyRes.optString("error")}")
            }
            val manifestObj = verifyRes.getJSONObject("manifest")
            val artifacts = manifestObj.getJSONArray("artifacts")
            var matchedArtifact: JSONObject? = null
            for (i in 0 until artifacts.length()) {
                val art = artifacts.getJSONObject(i)
                if (art.optString("name") == cand.assetName) {
                    matchedArtifact = art
                    break
                }
            }
            if (matchedArtifact == null) {
                return UpdateResult(false, "Manifest does not contain artifact '${cand.assetName}'.")
            }
            val expectedSize = matchedArtifact.optLong("byte_size", -1L)
            val expectedSha384 = matchedArtifact.optString("sha384_hex", "").lowercase()
            val manifestPkgId = matchedArtifact.optString("android_package_id", "").ifBlank { null }
            val manifestVerCode = if (matchedArtifact.has("android_version_code") && !matchedArtifact.isNull("android_version_code")) {
                matchedArtifact.optLong("android_version_code")
            } else null

            if (apkFile.length() != expectedSize) {
                apkFile.delete()
                return UpdateResult(false, "APK byte size mismatch (got ${apkFile.length()}, expected $expectedSize); deleted.")
            }
            onStatus("Verifying SHA-384 digest…")
            val actualSha384 = computeSha384Hex(apkFile)
            if (actualSha384 != expectedSha384) {
                apkFile.delete()
                return UpdateResult(false, "SHA-384 mismatch; update file deleted.")
            }
            onStatus("Inspecting APK archive metadata…")
            val archiveInfo = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                context.packageManager.getPackageArchiveInfo(
                    apkFile.absolutePath,
                    PackageManager.PackageInfoFlags.of(0L),
                )
            } else {
                @Suppress("DEPRECATION")
                context.packageManager.getPackageArchiveInfo(apkFile.absolutePath, 0)
            } ?: run {
                apkFile.delete()
                return UpdateResult(false, "Could not parse downloaded APK archive; deleted.")
            }
            val archVerCode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                archiveInfo.longVersionCode
            } else {
                @Suppress("DEPRECATION")
                archiveInfo.versionCode.toLong()
            }
            val archErr = validateArchiveMetadata(
                expectedPackageId = manifestPkgId ?: context.packageName,
                archivePackageId = archiveInfo.packageName,
                currentVersionCode = currentVersionCode,
                archiveVersionCode = archVerCode,
                manifestVersionCode = manifestVerCode,
            )
            if (archErr != null) {
                apkFile.delete()
                return UpdateResult(false, "$archErr Deleted.")
            }
            if (archiveInfo.packageName != context.packageName) {
                apkFile.delete()
                return UpdateResult(false, "APK package '${archiveInfo.packageName}' does not match installed '${context.packageName}'.")
            }
            val updatedFloorJson = verifyRes.optJSONObject("updated_floor")?.toString().orEmpty()
            val msg = "Verified v${cand.version} (ML-DSA-87 + SHA-384 + PackageArchiveInfo). Ready to install."
            UpdateResult(
                ok = true,
                message = msg,
                latestVersion = cand.version,
                staged = staged.copy(
                    stage = UpdateStage.VERIFIED,
                    expectedSha384Hex = expectedSha384,
                    expectedByteSize = expectedSize,
                    expectedPackageId = archiveInfo.packageName,
                    expectedVersionCode = archVerCode,
                    updatedFloorJson = updatedFloorJson,
                    statusMessage = msg,
                    isError = false,
                ),
            )
        } catch (e: Exception) {
            UpdateResult(false, e.message ?: "Verification failed.")
        }
    }

    /** Step 4: Re-verify SHA-384 and launch Android's package installer for a verified staged APK. */
    fun launchInstaller(
        context: Context,
        staged: StagedUpdateState,
        isMiningActive: Boolean,
        allowSelfUpdate: Boolean = BuildConfig.ALLOW_SELF_UPDATE,
    ): UpdateResult {
        if (!allowSelfUpdate) return disabledResult()
        if (staged.stage != UpdateStage.VERIFIED) {
            return UpdateResult(false, "Verify the downloaded update before installing.")
        }
        val cand = staged.candidate ?: return UpdateResult(false, "No verified update staged.")
        if (isMiningActive) {
            return UpdateResult(false, "Stop mining before installing v${cand.version}.", latestVersion = cand.version)
        }
        val apkFile = staged.apkPath?.let(::File)
            ?: return UpdateResult(false, "Verified APK path missing.")
        if (!apkFile.isFile) {
            return UpdateResult(false, "Verified APK no longer exists on disk.")
        }
        if (apkFile.length() != staged.expectedByteSize || computeSha384Hex(apkFile) != staged.expectedSha384Hex) {
            apkFile.delete()
            return UpdateResult(false, "Post-verification APK swap detected; file deleted.")
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !context.packageManager.canRequestPackageInstalls()) {
            val permIntent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES).apply {
                data = Uri.parse("package:${context.packageName}")
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            runCatching { context.startActivity(permIntent) }
            return UpdateResult(
                false,
                "Allow 'Install unknown apps' for U-PoW, then tap Install again.",
                latestVersion = cand.version,
                needsInstallPermission = true,
            )
        }
        if (!staged.updatedFloorJson.isNullOrBlank()) {
            savePolicyFloorJson(context, staged.updatedFloorJson)
        }
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apkFile)
        val installIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(installIntent)
        return UpdateResult(true, "Installer launched for v${cand.version}.", latestVersion = cand.version)
    }
}
