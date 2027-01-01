package local.upow.testnet1

import local.upow.testnet1.data.ActivityFilter
import local.upow.testnet1.data.ActivityItem
import local.upow.testnet1.data.transferStage
import local.upow.testnet1.data.TransferStage
import local.upow.testnet1.data.ActivityKind
import local.upow.testnet1.data.AppUpdater
import local.upow.testnet1.data.DeviceSafetySnapshot
import local.upow.testnet1.data.UserSettings
import local.upow.testnet1.data.filterActivity
import local.upow.testnet1.miner.MinerController
import local.upow.testnet1.ui.AppDest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.math.BigInteger

class MinerSettingsAndNavTest {
    @Test fun noConfirmationFromUnknownOrMissingHeight() {
        val tx = ActivityItem("test",ActivityKind.PENDING,"timeout",BigInteger.ONE)
        assertEquals(TransferStage.UNCERTAIN,tx.transferStage())
        assertEquals(TransferStage.WAITING,tx.copy(status="queued").transferStage())
        assertEquals(TransferStage.PENDING,tx.copy(status="mempool_accepted").transferStage())
        assertEquals(TransferStage.UNCERTAIN,tx.copy(status="Confirmed").transferStage())
        assertEquals(TransferStage.CONFIRMED,tx.copy(status="Confirmed",blockHeight=20L,confirmations=1L).transferStage())
        assertEquals(TransferStage.ORPHANED,tx.copy(status="orphaned").transferStage())
        assertEquals(TransferStage.RESTORED,tx.copy(status="restored_after_reorg").transferStage())
    }


    @Test
    fun r23_charging_and_plugged_in_never_trigger_low_battery_stop() {
        val defaults = UserSettings(lowBatteryGuardEnabled = true, lowBatteryThresholdPct = 20)
        for (source in listOf("AC", "USB", "Wireless", "Dock")) {
            for (pct in listOf(5, 15, 20)) {
                val pluggedSnap = DeviceSafetySnapshot(
                    batteryPct = pct,
                    tempCelsius = 34f,
                    thermalStatus = "normal",
                    lowMemory = false,
                    isInteractive = true,
                    isCharging = true,
                    isPluggedIn = true,
                    pluggedSource = source,
                )
                assertNull(
                    "Must NOT trigger battery_low when plugged in via $source at $pct%",
                    MinerController.evaluateMinerSafety(pluggedSnap, defaults, allowScreenOff = false),
                )
            }
        }
        // On battery at 15% with guard enabled -> must stop
        val onBatteryLow = DeviceSafetySnapshot(
            batteryPct = 15,
            tempCelsius = 34f,
            thermalStatus = "normal",
            isCharging = false,
            isPluggedIn = false,
            pluggedSource = "Battery",
        )
        assertEquals(
            "battery_low",
            MinerController.evaluateMinerSafety(onBatteryLow, defaults, allowScreenOff = false),
        )
    }

    @Test
    fun r23_disabling_low_battery_guard_in_settings_bypasses_stop_on_battery() {
        val settings = UserSettings(lowBatteryGuardEnabled = false, lowBatteryThresholdPct = 20)
        val snap = DeviceSafetySnapshot(
            batteryPct = 8,
            tempCelsius = 35f,
            thermalStatus = "normal",
            isCharging = false,
            isPluggedIn = false,
        )
        assertNull(MinerController.evaluateMinerSafety(snap, settings, allowScreenOff = false))
    }

    @Test
    fun r23_require_charging_thermal_and_wifi_guards() {
        val unplugged = DeviceSafetySnapshot(
            batteryPct = 80,
            tempCelsius = 36f,
            thermalStatus = "normal",
            isCharging = false,
            isPluggedIn = false,
        )
        assertEquals(
            "unplugged_pause",
            MinerController.evaluateMinerSafety(unplugged, UserSettings(requireChargingToMine = true), allowScreenOff = false),
        )
        assertEquals(
            "metered_network",
            MinerController.evaluateMinerSafety(unplugged, UserSettings(wifiOnlyMining = true), allowScreenOff = false, onMeteredCellular = true),
        )
        val hot = DeviceSafetySnapshot(
            batteryPct = 80,
            tempCelsius = 46f,
            thermalStatus = "elevated",
            isCharging = true,
            isPluggedIn = true,
        )
        assertEquals(
            "thermal_limit",
            MinerController.evaluateMinerSafety(hot, UserSettings(thermalGuardEnabled = true, thermalLimitCelsius = 45), allowScreenOff = false),
        )
        assertNull(
            MinerController.evaluateMinerSafety(hot, UserSettings(thermalGuardEnabled = false, thermalLimitCelsius = 45), allowScreenOff = false),
        )
    }

    @Test
    fun r23_full_cpu_and_multithread_locked_until_enabled_in_settings() {
        MinerController.applySettings(UserSettings(allowFullCpuUsage = false), availableCores = 8)
        MinerController.setDutyPct(100)
        MinerController.setThreadCount(4)
        assertEquals(85, MinerController.state.value.maxAllowedDuty)
        assertEquals(85, MinerController.state.value.dutyPct)
        assertEquals(1, MinerController.state.value.maxAllowedThreads)
        assertEquals(1, MinerController.state.value.threadCount)

        MinerController.applySettings(UserSettings(allowFullCpuUsage = true), availableCores = 8)
        MinerController.setDutyPct(100)
        MinerController.setThreadCount(4)
        assertEquals(100, MinerController.state.value.maxAllowedDuty)
        assertEquals(100, MinerController.state.value.dutyPct)
        assertEquals(8, MinerController.state.value.maxAllowedThreads)
        assertEquals(4, MinerController.state.value.threadCount)

        // Turning off again immediately re-clamps safely
        MinerController.applySettings(UserSettings(allowFullCpuUsage = false), availableCores = 8)
        assertEquals(85, MinerController.state.value.dutyPct)
        assertEquals(1, MinerController.state.value.threadCount)
    }

    @Test
    fun r22_five_tab_order_and_home_rename() {
        assertEquals(
            listOf("Home", "Wallet", "Miner", "Activity", "Settings"),
            AppDest.entries.map { it.label },
        )
    }

    @Test
    fun r06_semver_vectors_match_shared_contract() {
        assertTrue(AppUpdater.isNewerVersion("1.0.9-beta.2", "1.0.9-beta.10"))
        assertTrue(AppUpdater.isNewerVersion("1.0.9-beta.10", "1.0.9-rc.1"))
        assertTrue(AppUpdater.isNewerVersion("1.0.9-rc.1", "1.0.9"))
        assertFalse(AppUpdater.isNewerVersion("1.0.9+build.1", "1.0.9+build.2"))
        assertFalse(AppUpdater.isNewerVersion("1.0.9+build.2", "1.0.9+build.1"))
        assertNull(AppUpdater.parseSemVer("1.0"))
        assertNull(AppUpdater.parseSemVer("1.0.9-"))
        assertNull(AppUpdater.parseSemVer("1.0.9-01"))
        assertNotNull(AppUpdater.parseSemVer("android-v1.0.9-beta.2"))
    }

    @Test
    fun r09_journal_retry_after_http_date_and_rate_limited_filter() {
        val nowMs = 1_700_000_000_000L // 2023-11-14T22:13:20Z
        assertEquals(12L, TxJournalStore.parseRetryAfterSecs("12", nowMs))
        assertEquals(0L, TxJournalStore.parseRetryAfterSecs("0", nowMs))
        assertEquals(300L, TxJournalStore.parseRetryAfterSecs("9999", nowMs))
        assertEquals(30L, TxJournalStore.parseRetryAfterSecs("Tue, 14 Nov 2023 22:13:50 GMT", nowMs))

        val entry = TxJournalStore.JournalEntry(
            chainId = "aa",
            accountId = "acct1",
            txid = "bb".repeat(48),
            recipient = "ut21test",
            amountAtomic = BigInteger.TEN,
            feeAtomic = BigInteger.ONE,
            burnAtomic = BigInteger.ZERO,
            reservedOutpoints = listOf("cc:0"),
            status = "rate_limited",
            createdAtUnix = 1_700_000_000L,
            updatedAtUnix = 1_700_000_000L,
            confirmations = 0L,
            blockHeight = null,
            note = "429",
            retryAfterSecs = 10L,
            rawTxHex = "010203",
            retryNotBeforeMs = nowMs + 10_000L,
        )
        assertFalse(entry.canRetryAt(nowMs + 9_999L))
        assertEquals(1L, entry.retryWaitSecs(nowMs + 9_999L))
        assertTrue(entry.canRetryAt(nowMs + 10_000L))

        val pendingList = listOf(
            ActivityItem(
                txid = "bb".repeat(48),
                kind = ActivityKind.SENT,
                status = "Rate_limited",
                netAtomic = BigInteger.valueOf(-11),
                feeAtomic = BigInteger.ONE,
                burnAtomic = BigInteger.ZERO,
                blockHeight = null,
                confirmations = 0L,
                timestampUnix = 1_700_000_000L,
                summary = "ut21test",
                source = "journal",
            ),
        )
        assertEquals(1, filterActivity(pendingList, ActivityFilter.PENDING, "").size)
    }
}
