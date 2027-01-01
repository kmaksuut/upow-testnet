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
    private val ALLOWED_REDIRECT_HOSTS = setOf(
        "github.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
    )
    private const val MAX_APK_DOWNLOAD_BYTES = 120L * 1024L * 1024L
    private const val FLOOR_PREFS = "upow_update_policy_floor_v1"
    private const val FLOOR_KEY = "policy_floor_json"
    private const val PENDING_HANDOFF_KEY = "pending_handoff_json"

    // Pinned ML-DSA-87 release signing root keys: map of key_id_hex -> pubkey_hex (PQ03 / K04).
    // Callers/tests may override with emptyMap() to verify fail-closed behavior.
    val PINNED_ROOT_KEYS: Map<String, String> = mapOf(
        "dd786d5f0449f8d6deef1659825ddc3dccd1f0da1d807a73fad7015fb221261c" to "f312a0fbc5f2c64c179fee073e0adb34de30a17fad28d34565f1a211bbe4bc99d3466f8280f0567bfbb658e762c61e6993a87040f9b995e9498bb91f4640fcb452e31462ea8240d24e0d3a37f3514ffd6ca2ed9e2e561ba4453f119f1e810a43575baa7835d6ca9959488ac2634f5cd2b39ec403e072359ab83743011fa3286d6ff636853c595fd08307f9097a716dbda3863b0bf0cc009925d024a8913f738d276a0c5211448081feb00585901cd9144f365e4d196862d4ff489f819a99c244d98671864f62546665503a6b115320c4c4e923c8cb54080f09ad6b4f5e9c805bc9f541fa5839e65a7eaf9bd2fe819b718ef620c98b39eaa4e5129b90f7db5c83568ba4e42d3bd40accce8dc37bc543f627ef90a0c6f6722955b89d795bede5123851bdd2ea7412b418b596904c0cf6ece93dadffd875be375a9923ec958cecd7edf859c1bea0e15079018f70c62ede2c15d2c431ee25dde5a09761b8321fc2eb83e01a5a4eda19735c1c6ecd53bcb2f98da395ebd89a3f42e9a2bfc10432591d462c1de59003e90c556ed736119f9d978ef2b05e6114ce1f512b33be0ce81a9fd0fc26a3ab7aff6938bc7848c1e1f43d8e1c8cd5625938ddb72f94f6efe4087ad97e5b215503bebc26a5f4cf88981cfd716a9b4d3d726333565deab3fefad1b2717e16e23ccd3ec283013f28f09e1f7ce123edaabb35f1866032814a822ed1169e6737823684d59ecf2c981793311b3c5161abed7a6582219175cd25ae81651b8b80e387cfbf651cc7ec3558f2c0efbbfff0b1378d4bc998e8ec04245a8b6203a15bedfea750d6e348ba4880e641aeb2460f49160af3d7b630d6d1c4c659ed31fd23577b5df9e30920192c41e5e911428bc1615a5a6ef859e865e8657e7095fa5150af21148082be55e6bfbb89646970b24743c1bf19de263ad27ea39c2fb7c0cdafb31d0a607e826f3bc7d4a1f47061176070f3dd09a4d5606fd8ff2cbe3ff4e19961cad2630853050c22eb37e51aa7cd8d6ce782e7133f3aaa9295dbfeaee1e844ece4e2f78f5405534227c76a0f62ab8f3a5bda674ee1372b906d6acaea9fbdf181d6033635eff836b55684c1a40e9d54d38352e286c113878cedc26ce991bfcb290b638f528bfdfa2e52608e8a8324051a6a029107dee462446c807e7d5d001155f17956efcaaa5a417a65ddb04cdcb7ef840c2fa4466a5f278f3ca44855d071cb58f1bed30289187c011bfe7f722351859a6d47bc3b8b872db5b4984e4960af1c02516952287e748577c4cc3e9e7513fc23aac07ccb22ee0a63107fc5d7c57999043c0dcac0d6e36825cbc9ace96a8464af196b4e11a8e10fdde52a0f2961b6acea41d871252bb3207331c1a2295f9939d7efb197e5af662f4a3e5a43b80a9e1e5798e2f42e1a9472a3ea7ed6dfdc9f69f821c29c4cf475a04522971d4f880e2f8724b53f32327e10bf4c356583903103dc0b3c65ff2add6fd8a5e05db35b98caf4dd50f1ee6a4a414ab93e19808bcdcbc216164f9c96dadeb79994ea8669d770905002e1cda2ed496d84ec3956b009027b4cc99ad8026fc09fcb54a3d056f9aa7b1db7d41cb953e3aece68c9e3b1f71ae710819f2318fcdfcacd2086714c0919fbce42788268faf83568ff1b1b4af2080d0342b46e73e0d4e79ba4db9398829b190e2547166f8c35de50f6bd2b59fabd7a2cd9de2c1d500ae29c6a10db8dfa4c60299fd9c8b62b43b24b58fcff011e9c1fab18f904a57ff0f6feb0355327f4b691254be9d6a5d805bb065816152fd011e58ebcfdf765a238642c4b1b0eb3e990a4ba642352d0e5827705f2914fa81bdf383d94731c7f0313fec5eeb1977542d735db9a945732dd1018c0ec0ca4a7332b382e20ffdedf55a75caf70f9206af99b981e3c4ee493f25af1d31904b332505c594687b1eea412ec694f0b5c2cd0abb1e2dd6fee6299a828f32d85e818ec34c3a66000e30eaf6817bd0303f73f396114d037ca9e464ffb4d02cb28270623418eb45c4498a8ec257a2634f25622cd06131202e50bf38ddf15baa05737597b062c7e613b7f3870315065a264bc110e10a4ef06c77fa965afe027a33739377ec1c2478105dacd5c3fc467b75eb4c399fe6d215102880b057cd0f5df52d0a1b2822ac75f94e2a55052f6fe247d33333abc04f193994934a406838a67c00a7aced1d3ac10ae373bc2be80c629567c26dbe6a85a81cf1999f7eafc5c1dde6d1f2df9b18ad4b398ebb2fe94741d5ab659a8d592c99866b308270bfdc16da23dbfe4f92fa899feb5c4f05b113652f1c7a3266c6fef530c320ee4b570ff74c95d3a486af500b82ce2b4634c6ca67988a5493baab1cb0791a95c1c8bd4a0b9fa1476ef459a5faa47472d840835d2ab307eb5959380753f480f046e68858fc3a39be1278aba1cc71363e6c5f1f5b2f5f7fb3500939b5122f8340d84da92bdea8998147d293aaa32b0230ddaa14955cd2d094d48d2cb28faa883f818b97e0a57b2ad85d8bd45be6beba6aba27eb1cad79d5e473e811d0ff751e81746e552a979a5bf4a1231caf44fec0ff476faca45a87df72e9ec97d11832aa38cc6e5bd729b118ec63b3bb6f7b7274ef82f26859e64b3b52eb81323462f287db5f951dda85df39f7b225e6657295141d7f794baf20111c0bc84916d215da523a7eda384db8515ad2fe1d0c55c845a0ee7e5e04cf19421557310fcc40f40e01007f0f42bbe51415daa6b34da054930ae298607f0455569dcfd7eb18dbb6b335f699d788aaedbf569f8b1509c502fa396627647825d30dba62d74a8a49c04fb9c9a2a5de68c8afb70c7bd4dafeeeeee3b3d25b526e23a1b64e7157c8d9e4c9361afbe752e3aa7c694f6aa8dbeb83bae76df768baa3c80fbd1799671a50d495f0acb9d81362635c98e68f82a4acbcb67ffa4fa836eb42dc9575b5fe629f5ffa0721e6e0436c297876dfd01fa40d0ceaa92fc3a5d9147fa9abf27e9080a0d315aba3419a8c6d4583f48a7675a80e3793f8e7fdf19fcb994438a9034f390b7978a0a7623d71b443d1be5fff2174835b3dec3e9fa0e6a93331ddc1c82eb1bfcd36d4fa4663729583547dc9400b569f0ae85c7f0b83fdf01f661502d29e3c4e09ba66a1d5eae7de9dac94f85717afe677bbfd75d77b7ac5cc84611fd687d42d946e7eea24a72d7fa5b2c27d7ca836bf04d6650419e73647ee3626da30999428da4ef8d9309b21083609b6822089b5e0ffe49938ea94a06df7a36934290dfb9799a1db8affa957f9b93d760ef67c7bc8b06cc1f603623f7d8091ed3e80315e89c25dfa46c9a86bff16a28f71fbe8b5926658fa6c80691389b375e79615458856752fdef6d6394dba7f823f18e96d4097f9b7d455ad5cadd75cedf623f831b35c860169a3f3f864af43fefa964dc818649b38088a366e837b2d9bf1228a312ef51a96d700f96ce19135d4432781d73bf227c72e2440d97416e3c0c9159095dd220f8707fedf46880763076e9e14f3b9c6677a089c83660dea04fb8f5da6b8c43023ac291672870e99cdc9e3d73d5a376fc3a6a24a8d85ab34fabdb0438f7c380a5045f58655bac810aeb019e1b0537e8f45adbbdb6ba8ad79be8f90869802def813788304578ad2a3d72dc39091c3921e2b7052c8cbf8d3b3cf126ae34",
    )

    data class SemVer(val major: Int, val minor: Int, val patch: Int, val pre: List<String> = emptyList())

    /**
     * Strict SemVer 2.0.0 parser matching Rust `upow_crypto::release_manifest::parse_semver` (R06):
     * strips optional `android-v` / `v` tag prefix, ignores `+build` metadata for precedence,
     * rejects empty prerelease, non-canonical numeric leading zeros, and missing fields.
     */
    fun parseSemVer(raw: String): SemVer? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null
        val cleaned = when {
            trimmed.startsWith("android-v") -> trimmed.removePrefix("android-v")
            trimmed.startsWith("desktop-v") -> trimmed.removePrefix("desktop-v")
            trimmed.startsWith("v") -> trimmed.removePrefix("v")
            else -> trimmed
        }
        val buildParts = cleaned.split("+", limit = 2)
        val mainAndPre = buildParts[0]
        if (buildParts.size == 2 && buildParts[1].isEmpty()) return null
        val split = mainAndPre.split("-", limit = 2)
        val core = split[0].split(".")
        if (core.size != 3) return null
        fun parseCoreNum(s: String): Int? {
            if (s.isEmpty() || !s.all { it in '0'..'9' }) return null
            if (s.length > 1 && s.startsWith('0')) return null
            return s.toIntOrNull()
        }
        val maj = parseCoreNum(core[0]) ?: return null
        val min = parseCoreNum(core[1]) ?: return null
        val pat = parseCoreNum(core[2]) ?: return null
        val preIdents = if (split.size == 2) {
            val preStr = split[1]
            if (preStr.isEmpty()) return null
            val parts = preStr.split(".")
            for (p in parts) {
                if (p.isEmpty()) return null
                if (!p.all { it in '0'..'9' || it in 'a'..'z' || it in 'A'..'Z' || it == '-' }) return null
                if (p.all { it in '0'..'9' } && p.length > 1 && p.startsWith('0')) return null
            }
            parts
        } else {
            emptyList()
        }
        return SemVer(maj, min, pat, preIdents)
    }

    fun compareSemVer(a: SemVer, b: SemVer): Int {
        val coreCmp = compareValuesBy(a, b, { it.major }, { it.minor }, { it.patch })
        if (coreCmp != 0) return coreCmp
        if (a.pre.isEmpty() && b.pre.isEmpty()) return 0
        if (a.pre.isEmpty()) return 1 // release > prerelease
        if (b.pre.isEmpty()) return -1
        val n = minOf(a.pre.size, b.pre.size)
        for (i in 0 until n) {
            val pa = a.pre[i]
            val pb = b.pre[i]
            if (pa == pb) continue
            val aNum = pa.all { it in '0'..'9' }
            val bNum = pb.all { it in '0'..'9' }
            return when {
                aNum && bNum -> pa.toBigInteger().compareTo(pb.toBigInteger())
                aNum && !bNum -> -1
                !aNum && bNum -> 1
                else -> pa.compareTo(pb)
            }
        }
        return a.pre.size.compareTo(b.pre.size)
    }

    fun isNewerVersion(current: String, candidate: String): Boolean {
        val c = parseSemVer(current) ?: return false
        val n = parseSemVer(candidate) ?: return false
        return compareSemVer(n, c) > 0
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

    fun savePolicyFloorJson(context: Context, json: String): Boolean =
        context.getSharedPreferences(FLOOR_PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(FLOOR_KEY, json)
            .commit()

    fun savePendingHandoffJson(context: Context, json: String): Boolean =
        context.getSharedPreferences(FLOOR_PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(PENDING_HANDOFF_KEY, json)
            .commit()

    fun loadPendingHandoffJson(context: Context): String =
        context.getSharedPreferences(FLOOR_PREFS, Context.MODE_PRIVATE)
            .getString(PENDING_HANDOFF_KEY, "")
            .orEmpty()

    private fun openFollowingHttpsRedirects(
        startUrl: String,
        accept: String?,
        connectTimeoutMs: Int,
        readTimeoutMs: Int,
    ): HttpURLConnection {
        var currentUrl = startUrl
        for (hop in 0 until 6) {
            val parsed = URL(currentUrl)
            require(parsed.protocol.equals("https", ignoreCase = true)) { "Refusing non-HTTPS update URL: $currentUrl" }
            if (hop > 0) {
                require(ALLOWED_REDIRECT_HOSTS.contains(parsed.host.lowercase())) {
                    "Refusing redirect to unauthorized host: ${parsed.host}"
                }
            }
            val conn = (parsed.openConnection() as HttpURLConnection).apply {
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
                currentUrl = URL(parsed, loc).toString()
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
            var totalRead = 0L
            conn.inputStream.use { input ->
                dest.outputStream().use { output ->
                    val buf = ByteArray(16 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n <= 0) break
                        totalRead += n
                        if (totalRead > MAX_APK_DOWNLOAD_BYTES) {
                            dest.delete()
                            error("APK download exceeded maximum size limit ($MAX_APK_DOWNLOAD_BYTES bytes)")
                        }
                        output.write(buf, 0, n)
                    }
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
            val archiveFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                PackageManager.GET_SIGNING_CERTIFICATES.toLong()
            } else {
                @Suppress("DEPRECATION")
                PackageManager.GET_SIGNATURES.toLong()
            }
            val archiveInfo = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                context.packageManager.getPackageArchiveInfo(
                    apkFile.absolutePath,
                    PackageManager.PackageInfoFlags.of(archiveFlags),
                )
            } else {
                @Suppress("DEPRECATION")
                context.packageManager.getPackageArchiveInfo(apkFile.absolutePath, archiveFlags.toInt())
            } ?: run {
                apkFile.delete()
                return UpdateResult(false, "Could not parse downloaded APK archive; deleted.")
            }
            // R08: verify signing certificate lineage continuity against currently installed package.
            val installedInfo = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                context.packageManager.getPackageInfo(
                    context.packageName,
                    PackageManager.PackageInfoFlags.of(archiveFlags),
                )
            } else {
                @Suppress("DEPRECATION")
                context.packageManager.getPackageInfo(context.packageName, archiveFlags.toInt())
            }
            val archSigs = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                archiveInfo.signingInfo?.apkContentsSigners?.map { it.toByteArray() }
            } else {
                @Suppress("DEPRECATION")
                archiveInfo.signatures?.map { it.toByteArray() }
            }.orEmpty()
            val instSigs = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                installedInfo.signingInfo?.let { si ->
                    (si.signingCertificateHistory ?: si.apkContentsSigners)?.map { it.toByteArray() }
                }
            } else {
                @Suppress("DEPRECATION")
                installedInfo.signatures?.map { it.toByteArray() }
            }.orEmpty()
            if (instSigs.isNotEmpty() && archSigs.isNotEmpty()) {
                val md = MessageDigest.getInstance("SHA-256")
                val archDigests = archSigs.map { md.digest(it).joinToString("") { b -> "%02x".format(b) } }.toSet()
                val instDigests = instSigs.map { md.digest(it).joinToString("") { b -> "%02x".format(b) } }.toSet()
                if (archDigests.intersect(instDigests).isEmpty()) {
                    apkFile.delete()
                    return UpdateResult(false, "APK signing certificate mismatch against installed app; deleted.")
                }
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
        val uri = FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", apkFile)
        val installIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val handoffJson = JSONObject()
            .put("version", cand.version)
            .put("sha384_hex", staged.expectedSha384Hex.orEmpty())
            .put("launched_at_unix", System.currentTimeMillis() / 1000L)
            .toString()
        if (!savePendingHandoffJson(context, handoffJson)) {
            return UpdateResult(false, "Could not persist pending update handoff state; installer not launched.")
        }
        val launchRes = runCatching { context.startActivity(installIntent) }
        if (launchRes.isFailure) {
            return UpdateResult(false, "Failed to launch system installer: ${launchRes.exceptionOrNull()?.message ?: "unknown error"}")
        }
        // Commit rollback floor ONLY AFTER installer launch succeeded (R08).
        if (!staged.updatedFloorJson.isNullOrBlank()) {
            if (!savePolicyFloorJson(context, staged.updatedFloorJson)) {
                return UpdateResult(true, "Installer launched for v${cand.version}, but rollback floor persistence failed.")
            }
        }
        return UpdateResult(true, "Pending handoff recorded and installer launched for v${cand.version}.", latestVersion = cand.version)
    }
}
