package local.upow.testnet1.miner

import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.os.BatteryManager
import android.os.Build
import android.os.PowerManager
import androidx.core.content.ContextCompat
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import local.upow.testnet1.BuildConfig
import local.upow.testnet1.UpowNative
import local.upow.testnet1.data.DeviceSafetySnapshot
import local.upow.testnet1.data.MinerLogEvent
import local.upow.testnet1.data.MinerUiState
import local.upow.testnet1.data.UserSettings
import local.upow.testnet1.notifications.UpowNotifier
import org.json.JSONObject

/**
 * Single owner for the Android Argon2d pinned pool session.
 * Survives rotation & recomposition cleanly; enforces hardware safety stops and
 * consent-gated opt-in foreground-service behavior (default OFF, transient per session).
 */
object MinerController {
    private val _state = MutableStateFlow(MinerUiState())
    val state: StateFlow<MinerUiState> = _state.asStateFlow()

    @Volatile private var runningFlag = false
    @Volatile private var workerThreads: List<Thread> = emptyList()
    @Volatile private var activeSessionGen = 0L
    @Volatile private var currentSettings: UserSettings = UserSettings()
    @Volatile private var lastStartParams: Pair<String, String>? = null

    fun setPayoutAddress(addr: String) {
        _state.update { it.copy(payoutAddress = addr.trim()) }
    }

    fun applySettings(
        settings: UserSettings,
        availableCores: Int = Runtime.getRuntime().availableProcessors().coerceAtLeast(1),
    ) {
        val n = settings.normalized()
        currentSettings = n
        val maxDuty = if (n.allowFullCpuUsage) 100 else 85
        val maxThreads = if (n.allowFullCpuUsage) availableCores.coerceIn(1, 16) else 1
        _state.update {
            it.copy(
                maxAllowedDuty = maxDuty,
                maxAllowedThreads = maxThreads,
                dutyPct = it.dutyPct.coerceIn(10, maxDuty),
                threadCount = it.threadCount.coerceIn(1, maxThreads),
            )
        }
    }

    fun setDutyPct(pct: Int) {
        val maxDuty = if (currentSettings.allowFullCpuUsage) 100 else 85
        _state.update { it.copy(dutyPct = pct.coerceIn(10, maxDuty), maxAllowedDuty = maxDuty) }
    }

    fun setThreadCount(count: Int) {
        val maxThreads = _state.value.maxAllowedThreads.coerceAtLeast(1)
        _state.update { it.copy(threadCount = count.coerceIn(1, maxThreads)) }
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
        // Optional auto-resume strictly when previously paused for power/battery (never after user stop).
        val cur = _state.value
        val params = lastStartParams
        if (currentSettings.autoResumeOnCharge &&
            !cur.isRunning &&
            cur.pausedForPower &&
            cur.consentGranted &&
            (snap.isPluggedIn || snap.isCharging) &&
            params != null
        ) {
            appendEvent("info", "Power connected. Reconnecting for a new pool payout review.")
            start(context, params.first, params.second)
        }
        return snap
    }

    /**
     * Pure testable safety decision (R23):
     * - NEVER returns `"battery_low"` when plugged in or charging!
     * - NEVER returns `"battery_low"` when `settings.lowBatteryGuardEnabled == false`!
     * - Enforces `requireChargingToMine`, `thermalGuardEnabled`/`thermalLimitCelsius`, and `wifiOnlyMining`.
     */
    fun evaluateMinerSafety(
        safety: DeviceSafetySnapshot,
        settings: UserSettings,
        allowScreenOff: Boolean,
        onMeteredCellular: Boolean = false,
    ): String? {
        if (!allowScreenOff && !safety.isInteractive) return "screen_locked"
        if (safety.lowMemory) return "memory_pressure"
        val onPower = safety.isPluggedIn || safety.isCharging
        if (settings.requireChargingToMine && !onPower) return "unplugged_pause"
        if (settings.lowBatteryGuardEnabled &&
            !onPower &&
            safety.batteryPct in 0..settings.lowBatteryThresholdPct.coerceIn(5, 50)
        ) {
            return "battery_low"
        }
        if (settings.thermalGuardEnabled) {
            if (safety.tempCelsius > 0f && safety.tempCelsius >= settings.thermalLimitCelsius.coerceIn(36, 55).toFloat()) {
                return "thermal_limit"
            }
            if (safety.thermalStatus == "severe") return "thermal_status_severe"
        }
        if (settings.wifiOnlyMining && onMeteredCellular) return "metered_network"
        return null
    }

    private fun isMeteredCellular(context: Context): Boolean {
        val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return false
        val net = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(net) ?: return false
        return caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) &&
            !caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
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
        var plugged = 0
        var batStatus = -1
        if (bat != null) {
            val level = bat.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = bat.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            if (level >= 0) pct = (level * 100) / scale
            val tempTenths = bat.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, 0)
            if (tempTenths > 0) tempC = tempTenths / 10f
            plugged = bat.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0)
            batStatus = bat.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
        }
        val isPluggedIn = plugged != 0
        val pluggedSource = when {
            (plugged and BatteryManager.BATTERY_PLUGGED_AC) != 0 -> "AC"
            (plugged and BatteryManager.BATTERY_PLUGGED_USB) != 0 -> "USB"
            (plugged and BatteryManager.BATTERY_PLUGGED_WIRELESS) != 0 -> "Wireless"
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                (plugged and BatteryManager.BATTERY_PLUGGED_DOCK) != 0 -> "Dock"
            isPluggedIn -> "External"
            else -> "Battery"
        }
        val isCharging = batStatus == BatteryManager.BATTERY_STATUS_CHARGING ||
            batStatus == BatteryManager.BATTERY_STATUS_FULL ||
            isPluggedIn
        val thermalLimit = currentSettings.thermalLimitCelsius.coerceIn(36, 55).toFloat()
        val thermal = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && pm != null) {
            when {
                pm.currentThermalStatus >= PowerManager.THERMAL_STATUS_SEVERE -> "severe"
                pm.currentThermalStatus >= PowerManager.THERMAL_STATUS_MODERATE -> "elevated"
                pm.currentThermalStatus == PowerManager.THERMAL_STATUS_NONE || pm.currentThermalStatus == PowerManager.THERMAL_STATUS_LIGHT -> "normal"
                else -> "unavailable"
            }
        } else if (tempC <= 0f) {
            "unavailable"
        } else if (tempC >= thermalLimit) {
            "severe"
        } else if (tempC >= thermalLimit - 4f) {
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
            isCharging = isCharging,
            isPluggedIn = isPluggedIn,
            pluggedSource = pluggedSource,
            batteryStatus = batStatus,
        )
    }

    private fun checkSafetyStopReason(context: Context, allowScreenOff: Boolean): String? {
        val s = readSafety(context)
        _state.update { it.copy(safety = s) }
        return evaluateMinerSafety(
            safety = s,
            settings = currentSettings,
            allowScreenOff = allowScreenOff,
            onMeteredCellular = if (currentSettings.wifiOnlyMining) isMeteredCellular(context) else false,
        )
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

    @Synchronized
    fun start(context: Context, server: String, pin: String): String? {
        if (!BuildConfig.MINING_ENABLED) return "Mining is disabled in this build."
        val appCtx = context.applicationContext
        val snap = _state.value
        if (runningFlag || workerThreads.any { it.isAlive }) return null
        if (!snap.consentGranted) {
            appendEvent("warn", "Authorize CPU usage before starting mining.")
            return "Authorize CPU usage first."
        }
        if (server.isBlank() || pin.isBlank()) return "Select a provisioned pool first."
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
        val sessionGen = ++activeSessionGen
        val effThreads = if (currentSettings.allowFullCpuUsage) snap.threadCount.coerceIn(1, snap.maxAllowedThreads) else 1
        val effDutyInit = snap.dutyPct.coerceIn(10, if (currentSettings.allowFullCpuUsage) 100 else 85)
        val request = JSONObject().put("action", "start").put("server", server).put("pin", pin)
            .put("payout", addr).put("threads", effThreads).put("duty", effDutyInit)
        if (useForeground && runCatching { startForegroundService(appCtx) }.isFailure)
            return "Could not start the foreground service."
        val result = runCatching { JSONObject(UpowNative.nativePoolControl(request.toString())) }.getOrNull()
        if (result?.optBoolean("active") != true) {
            if (useForeground) stopForegroundService(appCtx)
            return "Pool unavailable. Check the private IP, port, identity and worker settings."
        }
        lastStartParams = Pair(server, pin)
        runningFlag = true
        _state.update {
            it.copy(
                isRunning = true,
                stateLabel = "connecting",
                reviewId = "",
                operatorFallback = "",
                pausedForPower = false,
                attempts = 0L,
                found = 0L,
                accepted = 0L,
                stale = 0L,
                unresolved = 0L,
                sessionHps = 0.0,
                lastStopReason = "—",
                providerUrl = server,
                threadCount = effThreads,
            )
        }
        appendEvent(
            "info",
            "Connecting to the pool. Check the operator address before starting CPU work.",
        )

        val monitor = Thread {
            var nextNotice = 0L
            var saved = false
            try {
                while (runningFlag && activeSessionGen == sessionGen) {
                    val bg = _state.value.backgroundOptIn && UpowNotifier.hasNotificationPermission(appCtx)
                    val guard = when {
                        !_state.value.consentGranted -> "consent_revoked"
                        !currentSettings.allowFullCpuUsage && (effThreads > 1 || effDutyInit > 85) -> "settings_changed"
                        else -> checkSafetyStopReason(appCtx, allowScreenOff = bg)
                    }
                    val v = JSONObject(UpowNative.nativePoolControl("""{"action":"status"}"""))
                    synchronized(this) {
                        if (runningFlag && activeSessionGen == sessionGen) {
                            _state.update { it.copy(
                                stateLabel = v.optString("state", "connecting"),
                                reviewId = v.optString("review").takeIf { v.optString("state") == "review" }.orEmpty(),
                                operatorFallback = v.optString("fallback").takeIf { it.startsWith("ut21") }.orEmpty(),
                                attempts = v.optLong("attempts"), found = v.optLong("blocks"),
                                accepted = v.optLong("accepted"), stale = v.optLong("rejected"),
                                unresolved = v.optLong("unresolved"),
                                sessionHps = v.optDouble("hps", 0.0),
                            ) }
                            if (!saved && v.optLong("jobs") > 0L && guard == null) {
                                val manual = server != BuildConfig.OFFICIAL_POOL || pin != BuildConfig.OFFICIAL_POOL_PIN
                                appCtx.getSharedPreferences("pool-v3", Context.MODE_PRIVATE).edit()
                                    .putBoolean("custom", manual)
                                    .putString("endpoint", if (manual) server else "")
                                    .putString("pin", if (manual) pin else "").apply()
                                saved = true
                            }
                            val now = android.os.SystemClock.elapsedRealtime()
                            if (bg && now >= nextNotice) {
                                nextNotice = now + 3000
                                UpowNotifier.updateMiningNotification(appCtx, _state.value.stateLabel,
                                    _state.value.sessionHps, effDutyInit, _state.value.safety.tempCelsius)
                            }
                            if (guard != null || !v.optBoolean("active"))
                                stopInternal(appCtx, guard ?: v.optString("state", "pool_error"))
                        }
                    }
                    Thread.sleep(750)
                }
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
            } finally {
                synchronized(this) {
                    if (runningFlag && activeSessionGen == sessionGen) stopInternal(appCtx, "pool_error")
                }
            }
        }
        workerThreads = listOf(monitor)
        runCatching { monitor.start() }.onFailure {
            stopInternal(appCtx, "monitor_error")
            return "Could not start device safety checks."
        }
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

    @Synchronized
    private fun stopInternal(context: Context, reason: String) {
        if (BuildConfig.MINING_ENABLED) runCatching { UpowNative.nativePoolControl("""{"action":"stop"}""") }
        runningFlag = false
        val threads = workerThreads
        workerThreads = emptyList()
        val pausedPower = reason == "battery_low" || reason == "unplugged_pause"
        if (reason == "user_stop" || reason == "app_closed") {
            lastStartParams = null
        }
        _state.update {
            it.copy(
                isRunning = false,
                stateLabel = "stopped",
                reviewId = "",
                operatorFallback = "",
                lastStopReason = reason,
                pausedForPower = pausedPower,
            )
        }
        activeSessionGen++
        threads.forEach { it.interrupt() }
        appendEvent("info", "Miner stopped ($reason).")
        stopForegroundService(context)
    }

    @Synchronized
    fun approve(context: Context, reviewId: String): String? {
        val snap = _state.value
        if (!BuildConfig.MINING_ENABLED || !runningFlag || !snap.consentGranted ||
            snap.stateLabel != "review" || snap.operatorFallback.isBlank() ||
            reviewId.isBlank() || reviewId != snap.reviewId
        ) return "Pool review expired. Reconnect and verify the address again."
        val reason = checkSafetyStopReason(context.applicationContext, allowScreenOff = false)
        if (reason != null) {
            stopInternal(context.applicationContext, reason)
            return "Safety limit active: $reason"
        }
        val request = JSONObject().put("action", "approve").put("review", reviewId)
        val reply = runCatching { JSONObject(UpowNative.nativePoolControl(request.toString())) }.getOrNull()
        if (reply?.optBoolean("active") != true) return "Approval expired. Connect again."
        _state.update { it.copy(stateLabel = "connecting", reviewId = "", operatorFallback = "") }
        return null
    }

    fun stop(context: Context, reason: String = "user_stop") {
        stopInternal(context.applicationContext, reason)
    }

    fun stopSync(context: Context, reason: String = "app_closed") {
        stopInternal(context.applicationContext, reason)
    }

    private fun startForegroundService(context: Context) {
        MinerServiceBridge.startForeground(context)
    }

    private fun stopForegroundService(context: Context) {
        MinerServiceBridge.stopForeground(context)
    }
}
