package local.upow.testnet1.miner

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.BatteryManager
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import androidx.core.content.ContextCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import local.upow.testnet1.UpowNative
import local.upow.testnet1.data.DeviceSafetySnapshot
import local.upow.testnet1.data.EXPECTED_CHAIN_ID
import local.upow.testnet1.data.EXPECTED_GENESIS_ID
import local.upow.testnet1.data.GatewayClient
import local.upow.testnet1.data.MinerLogEvent
import local.upow.testnet1.data.MinerUiState
import local.upow.testnet1.data.NETWORK_LABEL
import local.upow.testnet1.data.isAllowedGatewayUrl
import local.upow.testnet1.notifications.UpowNotifier
import org.json.JSONObject
import java.math.BigInteger

/**
 * Single owner for the Android Argon2d remote solo-mining session.
 * Survives rotation & recomposition cleanly; enforces hardware safety stops and
 * consent-gated opt-in foreground-service behavior (default OFF, transient per session).
 */
object MinerController {
    private val _state = MutableStateFlow(MinerUiState())
    val state: StateFlow<MinerUiState> = _state.asStateFlow()

    @Volatile private var runningFlag = false
    @Volatile private var workerThread: Thread? = null
    @Volatile private var activeSessionGen = 0L

    fun setPayoutAddress(addr: String) {
        _state.update { it.copy(payoutAddress = addr.trim()) }
    }

    fun setDutyPct(pct: Int) {
        _state.update { it.copy(dutyPct = pct.coerceIn(10, 85)) }
    }

    fun setConsent(granted: Boolean) {
        _state.update { it.copy(consentGranted = granted) }
    }

    fun setBackgroundOptIn(context: Context, enabled: Boolean): Boolean {
        if (enabled && !UpowNotifier.hasNotificationPermission(context)) {
            appendEvent("warn", "Background mining requires notification permission.")
            _state.update { it.copy(backgroundOptIn = false) }
            return false
        }
        _state.update { it.copy(backgroundOptIn = enabled) }
        if (!enabled && _state.value.isRunning) {
            stopForegroundService(context)
        }
        appendEvent(
            "info",
            if (enabled) "Opt-in background mining enabled for this session only."
            else "Background mining disabled; mining stops when app leaves screen.",
        )
        return true
    }

    fun refreshSafety(context: Context): DeviceSafetySnapshot {
        val snap = readSafety(context)
        _state.update { it.copy(safety = snap) }
        return snap
    }

    private fun readSafety(context: Context): DeviceSafetySnapshot {
        val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
        val isInteractive = pm?.isInteractive ?: true
        val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
        val mi = ActivityManager.MemoryInfo()
        val lowMem = if (am != null) {
            am.getMemoryInfo(mi)
            mi.lowMemory
        } else {
            false
        }
        val bat = context.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        var pct = -1
        var tempC = -1f
        if (bat != null) {
            val level = bat.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = bat.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            if (level >= 0) pct = (level * 100) / scale
            val tempTenths = bat.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0)
            if (tempTenths > 0) tempC = tempTenths / 10f
        }
        val thermal = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && pm != null) {
            when {
                pm.currentThermalStatus >= PowerManager.THERMAL_STATUS_SEVERE -> "severe"
                pm.currentThermalStatus >= PowerManager.THERMAL_STATUS_MODERATE -> "elevated"
                pm.currentThermalStatus == PowerManager.THERMAL_STATUS_NONE || pm.currentThermalStatus == PowerManager.THERMAL_STATUS_LIGHT -> "normal"
                else -> "unavailable"
            }
        } else if (tempC <= 0f) {
            "unavailable"
        } else if (tempC >= 42f) {
            "severe"
        } else if (tempC >= 38f) {
            "elevated"
        } else {
            "normal"
        }
        return DeviceSafetySnapshot(
            batteryPct = pct,
            tempCelsius = tempC,
            thermalStatus = thermal,
            lowMemory = lowMem,
            isInteractive = isInteractive,
        )
    }

    private fun checkSafetyStopReason(context: Context, allowScreenOff: Boolean): String? {
        val s = refreshSafety(context)
        if (!allowScreenOff && !s.isInteractive) return "screen_locked"
        if (s.lowMemory) return "memory_pressure"
        if (s.batteryPct in 0..20) return "battery_low"
        if (s.tempCelsius > 0f && s.tempCelsius >= 42.0f) return "thermal_limit"
        if (s.thermalStatus == "severe") return "thermal_status_severe"
        return null
    }

    private fun appendEvent(level: String, message: String) {
        val evt = MinerLogEvent(System.currentTimeMillis(), level, message)
        _state.update {
            it.copy(
                lastEvent = message,
                events = (listOf(evt) + it.events).take(60),
            )
        }
    }

    fun start(
        context: Context,
        gatewayBaseUrl: String,
        allowedHostsCsv: String,
        workToken: String = "",
    ): String? {
        val appCtx = context.applicationContext
        val snap = _state.value
        if (runningFlag || workerThread?.isAlive == true) return null
        if (!snap.consentGranted) {
            appendEvent("warn", "Authorize CPU usage before starting mining.")
            return "Authorize CPU usage first."
        }
        val cleanBase = gatewayBaseUrl.trim().trimEnd('/')
        if (!isAllowedGatewayUrl(cleanBase, allowedHostsCsv)) {
            appendEvent("warn", "Invalid or unauthorized HTTPS gateway URL.")
            return "Enter a trusted testnet HTTPS gateway URL."
        }
        val addr = snap.payoutAddress.trim()
        if (!addr.startsWith("ut21")) {
            appendEvent("warn", "Enter a valid ut21 payout address.")
            return "Enter a valid ut21 payout address."
        }
        val localAddrCheck = runCatching { JSONObject(UpowNative.nativeValidateAddress(addr)) }.getOrNull()
        val localOwnerHex = localAddrCheck?.takeIf { it.optBoolean("ok") }?.optString("owner_hex", "").orEmpty()
        if (localOwnerHex.length != 96) {
            appendEvent("warn", "Address failed local Bech32m checksum verification.")
            return "Invalid ut21 payout address checksum."
        }
        val preSafety = checkSafetyStopReason(appCtx, allowScreenOff = snap.backgroundOptIn)
        if (preSafety != null) {
            appendEvent("warn", "Cannot start mining: $preSafety")
            return "Safety limit active: $preSafety"
        }

        val useForeground = snap.backgroundOptIn && UpowNotifier.hasNotificationPermission(appCtx)
        if (useForeground) {
            startForegroundService(appCtx)
        }

        activeSessionGen = UpowNative.nativeCurrentRemoteSessionGen()
        val sessionGen = activeSessionGen
        runningFlag = true
        _state.update {
            it.copy(
                isRunning = true,
                stateLabel = "leasing",
                attempts = 0L,
                found = 0L,
                accepted = 0L,
                stale = 0L,
                sessionHps = 0.0,
                lastStopReason = "—",
                providerUrl = cleanBase,
            )
        }
        appendEvent("info", "Starting solo Argon2d worker (128 MiB scratchpad, work/rest ratio ${snap.dutyPct}%).")

        workerThread = Thread {
            val startedMonoMs = SystemClock.elapsedRealtime()
            var lastNotifMs = 0L
            while (runningFlag) {
                val bgAllowed = _state.value.backgroundOptIn && UpowNotifier.hasNotificationPermission(appCtx)
                val guard = checkSafetyStopReason(appCtx, allowScreenOff = bgAllowed)
                if (guard != null) {
                    stopInternal(appCtx, guard)
                    break
                }
                val liveDuty = _state.value.dutyPct.coerceIn(10, 85)
                val body = JSONObject()
                    .put("payout_address", addr)
                    .put("lease_secs", 30)
                    .put("nonce_span", 64)
                    .toString()
                val leaseRes = GatewayClient.postJson("$cleanBase/api/work/lease", body, workToken)
                if (!runningFlag) break
                if (leaseRes.first in listOf(401, 403, 404)) {
                    stopInternal(appCtx, if (leaseRes.first == 401) "provider_access_denied" else "work_provider_unavailable")
                    break
                }
                if (leaseRes.first !in 200..299) {
                    _state.update { it.copy(stateLabel = "waiting_job") }
                    runCatching { Thread.sleep(if (leaseRes.first == 429) 2500L else 1500L) }
                    continue
                }
                val job = runCatching { JSONObject(leaseRes.second) }.getOrNull()
                if (job == null ||
                    job.optString("payout_address") != addr ||
                    job.optString("chain_id_hex") != EXPECTED_CHAIN_ID ||
                    job.optString("genesis_id_hex") != EXPECTED_GENESIS_ID ||
                    job.optString("job_id").isEmpty() ||
                    job.optString("coinbase_tx_hex").isEmpty() ||
                    job.optLong("expires_at_unix", 0L) <= (System.currentTimeMillis() / 1000L)
                ) {
                    stopInternal(appCtx, "invalid_or_unverified_work")
                    break
                }
                // NEVER trust self-reported owner from server; ALWAYS pin locally decoded owner!
                job.put("expected_payout_owner_hex", localOwnerHex)
                val startBiOrNull = job.optString("nonce_start_str").ifEmpty { job.optString("nonce_start") }.toBigIntegerOrNull()
                val countBiOrNull = job.optString("nonce_count_str").ifEmpty { job.optString("nonce_count") }.toBigIntegerOrNull()
                val maxExclusive = BigInteger.ONE.shiftLeft(64)
                if (startBiOrNull == null || countBiOrNull == null ||
                    startBiOrNull < BigInteger.ZERO ||
                    countBiOrNull <= BigInteger.ZERO ||
                    countBiOrNull > BigInteger.valueOf(1024L) ||
                    startBiOrNull.add(countBiOrNull) > maxExclusive
                ) {
                    stopInternal(appCtx, "invalid_nonce_range")
                    break
                }
                val startBi: BigInteger = startBiOrNull
                val countBi: BigInteger = countBiOrNull
                var cursorBi: BigInteger = startBi
                val endBi: BigInteger = startBi.add(countBi)
                val jobId = job.optString("job_id", "")
                _state.update { it.copy(stateLabel = "hashing") }

                while (runningFlag && cursorBi < endBi) {
                    val innerBgAllowed = _state.value.backgroundOptIn && UpowNotifier.hasNotificationPermission(appCtx)
                    val g2 = checkSafetyStopReason(appCtx, allowScreenOff = innerBgAllowed)
                    if (g2 != null) {
                        stopInternal(appCtx, g2)
                        break
                    }
                    job.put("cursor_nonce", cursorBi.toString())
                    val ev = runCatching {
                        JSONObject(UpowNative.nativeEvalRemoteWorkSliceWithGen(job.toString(), 2, liveDuty, sessionGen))
                    }.getOrNull()
                    if (ev == null || !ev.optBoolean("ok")) {
                        stopInternal(appCtx, "pow_eval_error")
                        break
                    }
                    val addAttempts = ev.optLong("attempts", 0L)
                    val elapsedS = maxOf((SystemClock.elapsedRealtime() - startedMonoMs) / 1000.0, 0.1)
                    _state.update { cur ->
                        val nextAttempts = cur.attempts + addAttempts
                        cur.copy(
                            attempts = nextAttempts,
                            sessionHps = nextAttempts / elapsedS,
                        )
                    }
                    val nowMs = System.currentTimeMillis()
                    if (innerBgAllowed && nowMs - lastNotifMs >= 2000L) {
                        lastNotifMs = nowMs
                        val cur = _state.value
                        UpowNotifier.updateMiningNotification(
                            appCtx,
                            "Hashing",
                            cur.sessionHps,
                            cur.dutyPct,
                            cur.safety.tempCelsius,
                        )
                    }
                    if (ev.optBoolean("stopped") || ev.optBoolean("expired")) break
                    val nextBi = ev.optString("next_nonce_str").ifEmpty { ev.optString("next_nonce") }.toBigIntegerOrNull()
                    cursorBi = nextBi ?: cursorBi.add(BigInteger.ONE)

                    if (ev.optBoolean("found")) {
                        if (!runningFlag || activeSessionGen != sessionGen) break
                        _state.update { it.copy(found = it.found + 1) }
                        val winNonce = ev.optString("nonce_str").ifEmpty { ev.optString("nonce") }
                        if (winNonce.isEmpty()) {
                            stopInternal(appCtx, "invalid_winning_nonce")
                            break
                        }
                        appendEvent("ok", "Candidate found for job ${jobId.take(10)}… submitting.")
                        UpowNotifier.notifyBlockEvent(
                            appCtx,
                            "$NETWORK_LABEL:candidate:$jobId:$winNonce",
                            accepted = false,
                            title = "Candidate found",
                            detail = "Submitting candidate for job ${jobId.take(12)}…",
                        )
                        val subPayload = JSONObject()
                            .put("job_id", jobId)
                            .put("nonce_str", winNonce)
                            .put("nonce", winNonce)
                            .toString()
                        val subRes = GatewayClient.postJson("$cleanBase/api/work/submit", subPayload, workToken)
                        if (subRes.first == 401) {
                            stopInternal(appCtx, "provider_access_denied")
                            break
                        }
                        val subJson = runCatching { JSONObject(subRes.second) }.getOrNull()
                        when (subJson?.optString("status", "")) {
                            "committed", "already_committed" -> {
                                _state.update { it.copy(accepted = it.accepted + 1) }
                                val blkId = subJson.optString("block_id", jobId)
                                appendEvent("ok", "Block accepted on UPOW-TESTNET-2 (${blkId.take(12)}…).")
                                UpowNotifier.notifyBlockEvent(
                                    appCtx,
                                    "$NETWORK_LABEL:accepted:$blkId",
                                    accepted = true,
                                    title = "Block accepted",
                                    detail = "Accepted on UPOW-TESTNET-2 (${blkId.take(12)}…).",
                                )
                            }
                            "stale", "stale_job" -> {
                                _state.update { it.copy(stale = it.stale + 1) }
                                appendEvent("warn", "Submitted candidate was stale (new tip arrived).")
                            }
                            else -> {
                                appendEvent("warn", "Submit response HTTP ${subRes.first}.")
                            }
                        }
                        break
                    }
                    if (ev.optBoolean("exhausted")) break
                }
            }
        }.also { it.start() }
        return null
    }

    fun shouldStopOnHostStopped(isRunning: Boolean, backgroundOptIn: Boolean, hasNotifPermission: Boolean): Boolean =
        isRunning && (!backgroundOptIn || !hasNotifPermission)

    fun shouldStopOnHostDestroyed(isRunning: Boolean, isFinishing: Boolean, isChangingConfigurations: Boolean): Boolean =
        isRunning && isFinishing && !isChangingConfigurations

    fun onHostStopped(context: Context) {
        if (shouldStopOnHostStopped(_state.value.isRunning, _state.value.backgroundOptIn, UpowNotifier.hasNotificationPermission(context))) {
            stop(context, "app_backgrounded")
        }
    }

    fun onHostDestroyed(context: Context, isFinishing: Boolean, isChangingConfigurations: Boolean) {
        if (shouldStopOnHostDestroyed(_state.value.isRunning, isFinishing, isChangingConfigurations)) {
            stopSync(context, "app_closed")
        }
    }

    private fun stopInternal(context: Context, reason: String, synchronous: Boolean = false) {
        runningFlag = false
        val t = workerThread
        _state.update {
            it.copy(
                isRunning = false,
                stateLabel = "stopped",
                lastStopReason = reason,
            )
        }
        activeSessionGen = -1L
        t?.interrupt()
        appendEvent("info", "Miner stopped ($reason).")
        stopForegroundService(context)
        if (synchronous) {
            runCatching { UpowNative.nativeStopRemoteMiner() }
        } else {
            Thread { runCatching { UpowNative.nativeStopRemoteMiner() } }.start()
        }
    }

    fun stop(context: Context, reason: String = "user_stop") {
        stopInternal(context.applicationContext, reason, synchronous = false)
    }

    fun stopSync(context: Context, reason: String = "app_closed") {
        stopInternal(context.applicationContext, reason, synchronous = true)
    }

    private fun startForegroundService(context: Context) {
        runCatching {
            val intent = Intent(context, MinerForegroundService::class.java).apply {
                action = MinerForegroundService.ACTION_START
            }
            ContextCompat.startForegroundService(context, intent)
        }
    }

    private fun stopForegroundService(context: Context) {
        runCatching {
            context.stopService(Intent(context, MinerForegroundService::class.java))
        }
    }
}
