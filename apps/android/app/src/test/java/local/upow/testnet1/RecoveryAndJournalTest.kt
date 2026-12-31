package local.upow.testnet1

import local.upow.testnet1.data.AppUpdater
import local.upow.testnet1.data.BalanceBreakdown
import local.upow.testnet1.data.WalletAccountItem
import local.upow.testnet1.data.WalletDataState
import local.upow.testnet1.data.evaluateSpendReadiness
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.math.BigInteger

class RecoveryAndJournalTest {
    private fun entry(
        txid: String,
        status: String,
        updatedAt: Long,
        outpoint: String = "aa".repeat(48) + ":0",
    ) = TxJournalStore.JournalEntry(
        chainId = "chain-1",
        accountId = "acct-1",
        txid = txid,
        recipient = "ut21recipient",
        amountAtomic = BigInteger.valueOf(100L),
        feeAtomic = BigInteger.ONE,
        burnAtomic = BigInteger.ZERO,
        reservedOutpoints = listOf(outpoint),
        status = status,
        createdAtUnix = updatedAt,
        updatedAtUnix = updatedAt,
        confirmations = if (status == "confirmed") 5L else 0L,
        blockHeight = if (status == "confirmed") 100L else null,
        note = status,
    )

    @Test
    fun k02_spend_readiness_blocks_stale_readonly_watchonly_and_pending_recovery() {
        val freshBal = BalanceBreakdown(
            availableAtomic = BigInteger.TEN,
            spendableAtomic = BigInteger.TEN,
            tipHeight = 100L,
            dataState = WalletDataState.FRESH,
            canSpend = true,
            isLoaded = true,
            isStale = false,
        )
        val normalAcct = WalletAccountItem("a1", "Main", "ut21abc", "11".repeat(48))
        assertTrue(evaluateSpendReadiness(normalAcct, freshBal).ready)

        // Watch-only blocked
        val watchAcct = normalAcct.copy(isWatchOnly = true)
        assertFalse(evaluateSpendReadiness(watchAcct, freshBal).ready)
        assertEquals("watch_only", evaluateSpendReadiness(watchAcct, freshBal).reasonCode)

        // Pending K07 recovery blocked
        val pendAcct = normalAcct.copy(pendingOpId = "op-123")
        assertFalse(evaluateSpendReadiness(pendAcct, freshBal).ready)
        assertEquals("account_pending_recovery", evaluateSpendReadiness(pendAcct, freshBal).reasonCode)

        // Stale snapshot blocked
        val staleBal = freshBal.copy(isStale = true, staleReason = "no_peers", dataState = WalletDataState.ISOLATED_SNAPSHOT)
        assertFalse(evaluateSpendReadiness(normalAcct, staleBal).ready)

        // Unloaded balance blocked
        assertFalse(evaluateSpendReadiness(normalAcct, BalanceBreakdown()).ready)

        // Read-only balance blocked
        assertFalse(evaluateSpendReadiness(normalAcct, freshBal.copy(canSpend = false)).ready)

        // Busy blocked
        assertFalse(evaluateSpendReadiness(normalAcct, freshBal, walletBusy = true).ready)
    }

    @Test
    fun k03_journal_preserves_corrupt_json_and_retains_all_active_past_500_cap() {
        // Strict parse rejects corrupt/truncated JSON rather than silently wiping to []
        assertTrue(TxJournalStore.parseStrictJournalJson("{not valid json").isFailure)
        assertTrue(TxJournalStore.parseStrictJournalJson("").isFailure)

        // ParseRetryAfterSecs parses HTTP 429 Retry-After cleanly
        assertEquals(7L, TxJournalStore.parseRetryAfterSecs("7"))
        assertEquals(0L, TxJournalStore.parseRetryAfterSecs(" 0 "))
        assertNull(TxJournalStore.parseRetryAfterSecs("invalid"))
        assertNull(TxJournalStore.parseRetryAfterSecs(null))

        // Rate-limited and unknown statuses keep input reservations locked
        assertTrue(entry("t1", "rate_limited", 1L).isInputLocking())
        assertTrue(entry("t2", "unknown", 1L).isInputLocking())
        assertTrue(entry("t3", "pending", 1L).isInputLocking())
        assertTrue(entry("t4", "queued", 1L).isInputLocking())
        assertFalse(entry("t5", "confirmed", 1L).isInputLocking())
        assertFalse(entry("t6", "dropped", 1L).isInputLocking())

        // Retain ALL active entries even when resolved entries exceed 500
        val activeOld = listOf(
            entry("act-unknown", "unknown", 1L),
            entry("act-429", "rate_limited", 2L),
            entry("act-pending", "pending", 3L),
        )
        val resolvedMany = (1..600).map { i ->
            entry("res-$i", "confirmed", 100L + i)
        }
        val pruned = TxJournalStore.pruneRetainingAllActive(activeOld + resolvedMany, maxResolved = 500)
        assertEquals(503, pruned.size)
        val ids = pruned.map { it.txid }.toSet()
        assertTrue("act-unknown" in ids)
        assertTrue("act-429" in ids)
        assertTrue("act-pending" in ids)
        assertFalse("res-1" in ids)
        assertTrue("res-600" in ids)
    }

    @Test
    fun k07_reconciliation_preserves_referenced_pending_seals_and_handles_registry_error() {
        val keys = setOf(
            "pending_op-referenced",
            "pending_op-orphan",
            "account_main",
        )
        // Referenced pending seal must NOT be deleted
        val orphans = WalletKeyProtector.selectOrphanedPendingKeys(
            allKeys = keys,
            referencedOpIds = setOf("op-referenced"),
            registryLoadedOk = true,
        )
        assertEquals(setOf("pending_op-orphan"), orphans)

        // If accounts.json failed to load, NEVER delete ANY pending seal
        val safeEmpty = WalletKeyProtector.selectOrphanedPendingKeys(
            allKeys = keys,
            referencedOpIds = emptySet(),
            registryLoadedOk = false,
        )
        assertTrue(safeEmpty.isEmpty())
    }

    @Test
    fun k04_pq03_manifest_selection_and_archive_validation() {
        val json = """
            [
              {"tag_name":"v1.0.8","draft":false,"prerelease":true,"body":"notes","assets":[
                {"name":"upow-android-1.0.8-arm64-v8a.apk","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.8/upow-android-1.0.8-arm64-v8a.apk"},
                {"name":"release-manifest.json","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.8/release-manifest.json"},
                {"name":"release-manifest.json.sig","browser_download_url":"https://github.com/kmaksuut/upow-testnet/releases/download/v1.0.8/release-manifest.json.sig"}
              ]}
            ]
        """.trimIndent()
        val picked = AppUpdater.selectLatestPrereleaseApk(json, "1.0.7")
        assertNotNull(picked)
        assertNotNull(picked!!.manifestUrl)
        assertNotNull(picked.manifestSigUrl)

        // PackageArchiveInfo validation enforces package match, rollback floor, and manifest versionCode
        assertNull(
            AppUpdater.validateArchiveMetadata(
                expectedPackageId = "local.upow.testnet1",
                archivePackageId = "local.upow.testnet1",
                currentVersionCode = 10008L,
                archiveVersionCode = 10009L,
                manifestVersionCode = 10009L,
            ),
        )
        assertNotNull(
            AppUpdater.validateArchiveMetadata(
                expectedPackageId = "local.upow.testnet1",
                archivePackageId = "local.upow.evil",
                currentVersionCode = 10008L,
                archiveVersionCode = 10009L,
                manifestVersionCode = 10009L,
            ),
        )
        assertNotNull(
            AppUpdater.validateArchiveMetadata(
                expectedPackageId = "local.upow.testnet1",
                archivePackageId = "local.upow.testnet1",
                currentVersionCode = 10008L,
                archiveVersionCode = 10008L,
                manifestVersionCode = 10008L,
            ),
        )
        assertNotNull(
            AppUpdater.validateArchiveMetadata(
                expectedPackageId = "local.upow.testnet1",
                archivePackageId = "local.upow.testnet1",
                currentVersionCode = 10008L,
                archiveVersionCode = 10009L,
                manifestVersionCode = 10010L,
            ),
        )
    }
}
