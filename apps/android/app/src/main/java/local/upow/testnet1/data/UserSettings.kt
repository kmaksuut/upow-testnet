package local.upow.testnet1.data

import android.content.Context

/**
 * User-configurable Android preferences (R23).
 *
 * Mining & power controls are opt-in and only active when `BuildConfig.MINING_ENABLED == true`
 * (Direct flavor). General app preferences apply to both Direct and Play Store flavors.
 */
data class UserSettings(
    // Mining & Power Controls (Direct flavor only)
    val lowBatteryGuardEnabled: Boolean = true,
    val lowBatteryThresholdPct: Int = 20,
    val allowFullCpuUsage: Boolean = false, // Opt-in: unlocks 100% duty + multi-thread in Miner
    val requireChargingToMine: Boolean = false,
    val autoResumeOnCharge: Boolean = false,
    val thermalGuardEnabled: Boolean = true,
    val thermalLimitCelsius: Int = 45,
    val keepScreenAwakeWhileMining: Boolean = false,
    val wifiOnlyMining: Boolean = false,
    // General User Preferences (Direct & Play)
    val hideBalancesByDefault: Boolean = false,
    val autoRefreshIntervalSecs: Int = 30, // 0 = manual only, 15, 30, 60
    val activityPageSize: Int = 25, // 10, 25, 50
    val hapticFeedbackEnabled: Boolean = true,
    val redactLockscreenNotifications: Boolean = true,
) {
    fun normalized(): UserSettings = copy(
        lowBatteryThresholdPct = lowBatteryThresholdPct.coerceIn(5, 50),
        thermalLimitCelsius = thermalLimitCelsius.coerceIn(36, 55),
        autoRefreshIntervalSecs = when (autoRefreshIntervalSecs) {
            0, 15, 30, 60 -> autoRefreshIntervalSecs
            else -> 30
        },
        activityPageSize = when (activityPageSize) {
            10, 25, 50 -> activityPageSize
            else -> 25
        },
    )
}

object UserSettingsStore {
    private const val PREFS = "upow_user_settings_v1"

    private const val K_LOW_BAT_GUARD = "low_battery_guard_enabled"
    private const val K_LOW_BAT_PCT = "low_battery_threshold_pct"
    private const val K_ALLOW_FULL_CPU = "allow_full_cpu_usage"
    private const val K_REQUIRE_CHARGING = "require_charging_to_mine"
    private const val K_AUTO_RESUME_CHARGE = "auto_resume_on_charge"
    private const val K_THERMAL_GUARD = "thermal_guard_enabled"
    private const val K_THERMAL_LIMIT_C = "thermal_limit_celsius"
    private const val K_KEEP_SCREEN_AWAKE = "keep_screen_awake_while_mining"
    private const val K_WIFI_ONLY_MINING = "wifi_only_mining"

    private const val K_HIDE_BALANCES_DEFAULT = "hide_balances_by_default"
    private const val K_REFRESH_SECS = "auto_refresh_interval_secs"
    private const val K_ACTIVITY_PAGE_SIZE = "activity_page_size"
    private const val K_HAPTICS = "haptic_feedback_enabled"
    private const val K_REDACT_NOTIFS = "redact_lockscreen_notifications"

    fun load(context: Context): UserSettings {
        val p = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        return UserSettings(
            lowBatteryGuardEnabled = p.getBoolean(K_LOW_BAT_GUARD, true),
            lowBatteryThresholdPct = p.getInt(K_LOW_BAT_PCT, 20),
            allowFullCpuUsage = p.getBoolean(K_ALLOW_FULL_CPU, false),
            requireChargingToMine = p.getBoolean(K_REQUIRE_CHARGING, false),
            autoResumeOnCharge = p.getBoolean(K_AUTO_RESUME_CHARGE, false),
            thermalGuardEnabled = p.getBoolean(K_THERMAL_GUARD, true),
            thermalLimitCelsius = p.getInt(K_THERMAL_LIMIT_C, 45),
            keepScreenAwakeWhileMining = p.getBoolean(K_KEEP_SCREEN_AWAKE, false),
            wifiOnlyMining = p.getBoolean(K_WIFI_ONLY_MINING, false),
            hideBalancesByDefault = p.getBoolean(K_HIDE_BALANCES_DEFAULT, false),
            autoRefreshIntervalSecs = p.getInt(K_REFRESH_SECS, 30),
            activityPageSize = p.getInt(K_ACTIVITY_PAGE_SIZE, 25),
            hapticFeedbackEnabled = p.getBoolean(K_HAPTICS, true),
            redactLockscreenNotifications = p.getBoolean(K_REDACT_NOTIFS, true),
        ).normalized()
    }

    /** Persists settings synchronously; returns `false` if SharedPreferences commit failed (R08/R23). */
    fun save(context: Context, settings: UserSettings): Boolean {
        val n = settings.normalized()
        return context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(K_LOW_BAT_GUARD, n.lowBatteryGuardEnabled)
            .putInt(K_LOW_BAT_PCT, n.lowBatteryThresholdPct)
            .putBoolean(K_ALLOW_FULL_CPU, n.allowFullCpuUsage)
            .putBoolean(K_REQUIRE_CHARGING, n.requireChargingToMine)
            .putBoolean(K_AUTO_RESUME_CHARGE, n.autoResumeOnCharge)
            .putBoolean(K_THERMAL_GUARD, n.thermalGuardEnabled)
            .putInt(K_THERMAL_LIMIT_C, n.thermalLimitCelsius)
            .putBoolean(K_KEEP_SCREEN_AWAKE, n.keepScreenAwakeWhileMining)
            .putBoolean(K_WIFI_ONLY_MINING, n.wifiOnlyMining)
            .putBoolean(K_HIDE_BALANCES_DEFAULT, n.hideBalancesByDefault)
            .putInt(K_REFRESH_SECS, n.autoRefreshIntervalSecs)
            .putInt(K_ACTIVITY_PAGE_SIZE, n.activityPageSize)
            .putBoolean(K_HAPTICS, n.hapticFeedbackEnabled)
            .putBoolean(K_REDACT_NOTIFS, n.redactLockscreenNotifications)
            .commit()
    }
}
