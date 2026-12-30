package local.upow.testnet1

import local.upow.testnet1.data.ActivityFilter
import local.upow.testnet1.data.ActivityItem
import local.upow.testnet1.data.ActivityKind
import local.upow.testnet1.data.filterActivity
import local.upow.testnet1.data.formatUpowAtomic
import local.upow.testnet1.data.groupActivitiesByDate
import local.upow.testnet1.data.isAllowedGatewayUrl
import local.upow.testnet1.data.mergeAndDeduplicateActivity
import local.upow.testnet1.data.EXPECTED_CHAIN_ID
import local.upow.testnet1.data.EXPECTED_GENESIS_ID
import local.upow.testnet1.data.AppUpdater
import local.upow.testnet1.data.WalletDataState
import local.upow.testnet1.miner.MinerController
import local.upow.testnet1.data.parseStrictNonNegativeBigInt
import local.upow.testnet1.data.validateBalanceSnapshotFields
import local.upow.testnet1.qr.QrCodeBitmap
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.math.BigInteger
import java.time.LocalDate
import java.time.ZoneOffset

class UpowLogicTest {
    @Test
    fun formatsAtomicAmountsWithoutFloatDrift() {
        assertEquals("0.00000000", formatUpowAtomic(BigInteger.ZERO))
        assertEquals("1.00000000", formatUpowAtomic("100000000"))
        assertEquals("12345.67890123", formatUpowAtomic("1234567890123"))
        assertEquals("-0.50000000", formatUpowAtomic(BigInteger.valueOf(-50_000_000L)))
    }

    @Test
    fun validatesHttpsGatewayAllowListStrictly() {
        assertTrue(isAllowedGatewayUrl("https://193.35.154.178", "193.35.154.178"))
        assertTrue(isAllowedGatewayUrl("https://193.35.154.178:443/", "193.35.154.178,backup.example.org"))
        assertFalse(isAllowedGatewayUrl("http://193.35.154.178", "193.35.154.178"))
        assertFalse(isAllowedGatewayUrl("https://evil.example.org", "193.35.154.178"))
        assertFalse(isAllowedGatewayUrl("https://193.35.154.178/api", "193.35.154.178"))
        assertFalse(isAllowedGatewayUrl("https://user:pass@193.35.154.178", "193.35.154.178"))
    }

    @Test
    fun deduplicatesAndHandles1000SyntheticActivityRecords() {
        val baseTs = 1_798_500_000L
        val gateway = (0 until 1000).map { idx ->
            val kind = when (idx % 4) {
                0 -> ActivityKind.RECEIVED
                1 -> ActivityKind.MINING
                2 -> ActivityKind.SENT
                else -> ActivityKind.BURN
            }
            ActivityItem(
                txid = "a".repeat(88) + "%08d".format(idx),
                kind = kind,
                status = "Confirmed",
                netAtomic = if (kind == ActivityKind.RECEIVED || kind == ActivityKind.MINING) {
                    BigInteger.valueOf(100_000_000L)
                } else {
                    BigInteger.valueOf(-50_000_000L)
                },
                blockHeight = idx.toLong(),
                confirmations = (1000 - idx).toLong(),
                timestampUnix = baseTs - (idx * 120L),
                source = "gateway",
            )
        }
        val journalDup = ActivityItem(
            txid = "a".repeat(88) + "%08d".format(3),
            kind = ActivityKind.BURN,
            status = "Confirmed",
            netAtomic = BigInteger.valueOf(-50_000_000L),
            feeAtomic = BigInteger.valueOf(1_234L),
            burnAtomic = BigInteger.valueOf(25_000_000L),
            summary = "Protocol Burn",
            source = "journal",
        )
        val pendingOnly = ActivityItem(
            txid = "b".repeat(96),
            kind = ActivityKind.PENDING,
            status = "Pending",
            netAtomic = BigInteger.valueOf(-10_000_000L),
            timestampUnix = baseTs + 60L,
            source = "journal",
        )

        val merged = mergeAndDeduplicateActivity(gateway, listOf(journalDup, pendingOnly))
        assertEquals(1001, merged.size)
        assertEquals("Pending", merged.first().status)
        val enriched = merged.first { it.txid.endsWith("00000003") }
        assertEquals(BigInteger.valueOf(25_000_000L), enriched.burnAtomic)
        assertEquals(BigInteger.valueOf(1_234L), enriched.feeAtomic)

        val burnsOnly = filterActivity(merged, ActivityFilter.BURNS, "")
        assertEquals(250, burnsOnly.size)
        val searchHit = filterActivity(merged, ActivityFilter.ALL, "Protocol Burn")
        assertEquals(1, searchHit.size)
    }

    @Test
    fun groupsActivitiesByLocalDateLabels() {
        val zone = ZoneOffset.UTC
        val today = LocalDate.of(2026, 12, 29)
        val todaySec = today.atStartOfDay(zone).toEpochSecond() + 3600L
        val yestSec = today.minusDays(1).atStartOfDay(zone).toEpochSecond() + 3600L
        val items = listOf(
            ActivityItem("p", ActivityKind.PENDING, "Pending", BigInteger.ONE, timestampUnix = todaySec),
            ActivityItem("t", ActivityKind.RECEIVED, "Confirmed", BigInteger.ONE, blockHeight = 10, timestampUnix = todaySec),
            ActivityItem("y", ActivityKind.MINING, "Confirmed", BigInteger.ONE, blockHeight = 9, timestampUnix = yestSec),
        )
        val groups = groupActivitiesByDate(items, zone, today)
        assertEquals(listOf("Pending", "Today", "Yesterday"), groups.map { it.label })
    }

    @Test
    fun generatesValidQrMatrixForUt21Address() {
        val addr = "ut21q8ph8ccf6rsp5tjhgycpaam0faxn3fszcf96kvesqls3843kzyadkjsy5ree43auumpmv7st7wltlusdpkapp"
        val mat = QrCodeBitmap.generateQrMatrix(addr, 128)
        assertEquals(128 * 128, mat.size)
        val darkCount = mat.count { it }
        assertTrue("Expected non-trivial QR dark modules, got $darkCount", darkCount in 2000..14000)
    }

    @Test
    fun parsesStaleAndIsolatedSnapshotsWithoutRejectingAsInvalid() {
        val owner = "11".repeat(48)
        val tipId = "22".repeat(48)
        val iso = validateBalanceSnapshotFields(
            expectedOwnerHex = owner,
            ownerHex = owner,
            chainId = EXPECTED_CHAIN_ID,
            genesisId = EXPECTED_GENESIS_ID,
            totalStr = "100000000000",
            spendableStr = "80000000000",
            immatureStr = "20000000000",
            tipHeight = 740L,
            tipId = tipId,
            stale = true,
            staleReason = "no_peers",
            sourceNodeId = "node-1",
            sourceRole = "archive",
            fetchedAtUtc = "2026-12-30T12:00:00Z",
        )
        assertTrue(iso.ok)
        assertEquals(WalletDataState.ISOLATED_SNAPSHOT, iso.dataState)
        assertTrue(iso.stale)

        // Fresh zero is distinct from unavailable/stale
        val zero = validateBalanceSnapshotFields(
            expectedOwnerHex = owner,
            ownerHex = owner,
            chainId = EXPECTED_CHAIN_ID,
            genesisId = EXPECTED_GENESIS_ID,
            totalStr = "0",
            spendableStr = "0",
            immatureStr = "0",
            tipHeight = 740L,
            tipId = tipId,
            stale = false,
            staleReason = "fresh",
            sourceNodeId = "node-1",
            sourceRole = "archive",
            fetchedAtUtc = "2026-12-30T12:00:00Z",
        )
        assertTrue(zero.ok)
        assertEquals(WalletDataState.FRESH_ZERO, zero.dataState)
    }

    @Test
    fun validatesBigIntBeyondJsSafeIntegerAndRejectsBadMath() {
        val u64Max = "18446744073709551615"
        assertEquals(BigInteger(u64Max), parseStrictNonNegativeBigInt(u64Max))
        assertEquals(null, parseStrictNonNegativeBigInt("-1"))
        assertEquals(null, parseStrictNonNegativeBigInt("01"))
        assertEquals(null, parseStrictNonNegativeBigInt("12.3"))

        val owner = "11".repeat(48)
        val tipId = "22".repeat(48)
        // Wrong network
        val badNet = validateBalanceSnapshotFields(owner, owner, "00".repeat(32), EXPECTED_GENESIS_ID, "10", "10", "0", 1L, tipId, false, "fresh", "n", "r", "t")
        assertFalse(badNet.ok)
        assertEquals(WalletDataState.WRONG_NETWORK, badNet.dataState)
        // Wrong owner
        val badOwner = validateBalanceSnapshotFields(owner, "aa".repeat(48), EXPECTED_CHAIN_ID, EXPECTED_GENESIS_ID, "10", "10", "0", 1L, tipId, false, "fresh", "n", "r", "t")
        assertFalse(badOwner.ok)
        assertEquals(WalletDataState.INVALID_DATA, badOwner.dataState)
        // Spendable > total
        val badMath = validateBalanceSnapshotFields(owner, owner, EXPECTED_CHAIN_ID, EXPECTED_GENESIS_ID, "10", "11", "0", 1L, tipId, false, "fresh", "n", "r", "t")
        assertFalse(badMath.ok)
        assertEquals(WalletDataState.INVALID_DATA, badMath.dataState)
    }

    @Test
    fun selectsOnlyNewerPublishedPrereleaseApkAndChecksSums() {
        val json = """
            [
              {"tag_name":"v1.0.6","draft":false,"prerelease":false,"assets":[{"name":"upow-android-1.0.6-arm64-v8a.apk","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.6/upow-android-1.0.6-arm64-v8a.apk"}]},
              {"tag_name":"v1.0.7","draft":true,"prerelease":true,"assets":[{"name":"upow-android-1.0.7-arm64-v8a.apk","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.7/upow-android-1.0.7-arm64-v8a.apk"}]},
              {"tag_name":"v1.0.5","draft":false,"prerelease":true,"body":"notes","assets":[
                {"name":"upow-android-1.0.5-arm64-v8a.apk","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.5/upow-android-1.0.5-arm64-v8a.apk"},
                {"name":"SHA256SUMS.txt","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.5/SHA256SUMS.txt"}
              ]}
            ]
        """.trimIndent()
        val picked = AppUpdater.selectLatestPrereleaseApk(json, "1.0.4")
        assertTrue(picked != null)
        assertEquals("v1.0.5", picked!!.tagName)
        assertEquals("upow-android-1.0.5-arm64-v8a.apk", picked.assetName)
        assertEquals(null, AppUpdater.selectLatestPrereleaseApk(json, "1.0.5"))
        val sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  upow-android-1.0.5-arm64-v8a.apk\n"
        assertEquals(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            AppUpdater.parseSha256Sums(sums, "upow-android-1.0.5-arm64-v8a.apk"),
        )
    }

    @Test
    fun minerBackgroundVsCloseStopDecisions() {
        assertTrue(MinerController.shouldStopOnHostStopped(isRunning = true, backgroundOptIn = false, hasNotifPermission = true))
        assertTrue(MinerController.shouldStopOnHostStopped(isRunning = true, backgroundOptIn = true, hasNotifPermission = false))
        assertFalse(MinerController.shouldStopOnHostStopped(isRunning = true, backgroundOptIn = true, hasNotifPermission = true))
        assertTrue(MinerController.shouldStopOnHostDestroyed(isRunning = true, isFinishing = true, isChangingConfigurations = false))
        assertFalse(MinerController.shouldStopOnHostDestroyed(isRunning = true, isFinishing = true, isChangingConfigurations = true))
    }
}
