package local.upow.testnet1.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Checkbox
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import local.upow.testnet1.BuildConfig
import local.upow.testnet1.data.MinerUiState
import local.upow.testnet1.miner.MinerController
import local.upow.testnet1.notifications.UpowNotifier
import local.upow.testnet1.theme.MonoStyle
import local.upow.testnet1.theme.UpowColors
import local.upow.testnet1.theme.UpowIcons
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@Composable
fun MinerScreen(
    ui: AppUiState,
    miner: MinerUiState,
    onRequestNotificationPermission: () -> Unit,
    onPostMessage: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val scroll = rememberScrollState()
    var showDetails by remember { mutableStateOf(false) }
    var showEventHistory by remember { mutableStateOf(false) }
    val prefs = remember { context.getSharedPreferences("pool-v3", android.content.Context.MODE_PRIVATE) }
    var custom by remember { mutableStateOf(prefs.getBoolean("custom", false)) }
    var poolServer by remember { mutableStateOf(prefs.getString("endpoint", "") ?: "") }
    var poolPin by remember { mutableStateOf(prefs.getString("pin", "") ?: "") }
    val selectedServer = if (custom) poolServer.trim() else BuildConfig.OFFICIAL_POOL
    val selectedPin = if (custom) poolPin.trim() else BuildConfig.OFFICIAL_POOL_PIN
    val timeFmt = remember { SimpleDateFormat("HH:mm:ss", Locale.US) }

    val stateTone = when {
        miner.isRunning && miner.stateLabel == "hashing" -> PillTone.GREEN
        miner.isRunning -> PillTone.INFO
        miner.lastStopReason in listOf("battery_low", "thermal_limit", "thermal_status_severe", "memory_pressure") -> PillTone.WARN
        else -> PillTone.NEUTRAL
    }

    Column(
        modifier = modifier
            .verticalScroll(scroll)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // Flavor gate for Play Store distribution
        if (!BuildConfig.MINING_ENABLED) {
            UpowCard {
                Text("Pool mining", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                NoticeBanner(
                    tone = PillTone.INFO,
                    title = "Not included in Play Store build",
                    body = "On-device Argon2d mining is disabled in this distribution flavor.",
                )
            }
            return@Column
        }

        // Stable primary status + Start/Stop card (never shifts when a block arrives)
        UpowCard(containerColor = UpowColors.Surface, borderColor = UpowColors.LineStrong) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column {
                    Text("Pool mining", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                    Text("Argon2d · 128 MiB scratchpad", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                }
                StatusPill(
                    text = miner.stateLabel.replace('_', ' ').replaceFirstChar { it.uppercase() },
                    tone = stateTone,
                )
            }

            Spacer(Modifier.height(2.dp))
            Text("Session hashrate", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
            Text(
                text = String.format(Locale.US, "%.2f H/s", miner.sessionHps),
                style = MaterialTheme.typography.displaySmall,
                color = if (miner.isRunning) UpowColors.Green else UpowColors.Text,
            )

            if (miner.isRunning) {
                Text("Pool target " + miner.providerUrl, color = UpowColors.Muted)
                Text("Stop before changing CPU settings or pools.", color = UpowColors.Muted)
            } else {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Switch(checked = custom, onCheckedChange = { custom = it })
                    Text("  Use a custom pool", color = UpowColors.Text)
                }
                if (custom) {
                    OutlinedTextField(value = poolServer, onValueChange = { poolServer = it.take(64) },
                        label = { Text("Private pool IP and port") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = poolPin, onValueChange = { poolPin = it.take(64) },
                        label = { Text("Pool ID (64 hex digits)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    Text("Check the ID with the operator before sharing your payout address.", color = UpowColors.Muted)
                } else {
                    Text(if (selectedServer.isBlank()) "Official U-PoW pool unavailable in this build."
                         else "Official U-PoW pool at " + selectedServer, color = UpowColors.Muted)
                }
            }
            Text("Mini targets one share every 45 seconds. Direct payouts have a 0% fee and no minimum. The first empty-window job pays the operator fallback. Stale work earns no credit. Rewards mature after 100 blocks.", color = UpowColors.Muted)
            OutlinedTextField(
                value = miner.payoutAddress,
                onValueChange = MinerController::setPayoutAddress,
                label = { Text("Payout address (ut21…)") },
                textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.bodySmall.fontSize),
                singleLine = true,
                enabled = !miner.isRunning,
                modifier = Modifier.fillMaxWidth(),
            )
            if (ui.activeAccount != null && !miner.isRunning) {
                TextButton(onClick = { MinerController.setPayoutAddress(ui.activeAccount!!.address) }) {
                    Text("Use active account (${ui.activeAccount!!.label})", color = UpowColors.Accent)
                }
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .toggleable(
                        value = miner.consentGranted,
                        enabled = !miner.isRunning,
                        role = Role.Checkbox,
                        onValueChange = MinerController::setConsent,
                    ),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Checkbox(
                    checked = miner.consentGranted,
                    onCheckedChange = null,
                )
                Text(
                    "I explicitly authorize CPU mining on this phone (stops on low battery, heat, or memory pressure).",
                    style = MaterialTheme.typography.bodySmall,
                    color = UpowColors.Text,
                )
            }

            // Fixed Start / Stop button slot
            if (miner.isRunning) {
                if (miner.stateLabel == "review" && miner.reviewId.isNotBlank() && miner.operatorFallback.isNotBlank()) {
                    Text("Check the first payout", style = MaterialTheme.typography.titleMedium)
                    Text("An empty work window pays the entire block reward to this operator address.")
                    Text(miner.operatorFallback, style = MonoStyle, color = UpowColors.Accent)
                    Text("Verify the address with the operator. Approval expires in 60 seconds. No mining has started.")
                    PrimaryActionButton(
                        label = "Approve and start mining",
                        icon = UpowIcons.Play,
                        enabled = miner.consentGranted,
                        onClick = { MinerController.approve(context, miner.reviewId)?.let { onPostMessage(it) } },
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
                PrimaryActionButton(
                    label = if (miner.stateLabel == "hashing") "Stop mining" else "Cancel connection",
                    icon = UpowIcons.Stop,
                    containerColor = UpowColors.Neg,
                    contentColor = UpowColors.Text,
                    onClick = { MinerController.stop(context, "user_stop") },
                    modifier = Modifier.fillMaxWidth(),
                )
            } else {
                PrimaryActionButton(
                    label = "Connect and review",
                    icon = UpowIcons.Play,
                    enabled = miner.consentGranted && selectedServer.isNotBlank() && selectedPin.length == 64,
                    onClick = {
                        val err = MinerController.start(
                            context = context,
                            server = selectedServer,
                            pin = selectedPin,
                        )
                        if (err != null) onPostMessage(err)
                    },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        // Device safety & CPU duty cycle (R23: charging bypass, low-battery toggle, opt-in 100% CPU & multi-thread)
        val settings = ui.settings
        val onPower = miner.safety.isPluggedIn || miner.safety.isCharging
        val batteryLowWarn = settings.lowBatteryGuardEnabled &&
            !onPower &&
            miner.safety.batteryPct in 0..settings.lowBatteryThresholdPct
        val batteryText = when {
            miner.safety.batteryPct < 0 -> "Unavailable"
            onPower -> "${miner.safety.pluggedSource} · ${miner.safety.batteryPct}%"
            else -> "${miner.safety.batteryPct}%"
        }
        val batteryColor = when {
            miner.safety.batteryPct < 0 -> UpowColors.Muted
            onPower -> UpowColors.Green
            batteryLowWarn -> UpowColors.Neg
            else -> UpowColors.Text
        }
        val dutyChoices = if (settings.allowFullCpuUsage) {
            listOf(25 to "25%", 50 to "50%", 75 to "75%", 100 to "100% Max")
        } else {
            listOf(25 to "Quiet 25%", 50 to "Balanced 50%", 75 to "High 75%")
        }
        UpowCard {
            Text("Device Safety & CPU", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
            if (miner.isRunning) {
                Text("CPU duty " + miner.dutyPct + "% / threads " + miner.threadCount, color = UpowColors.Muted)
            } else {
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    dutyChoices.forEach { (pct, label) ->
                        SelectablePillChip(
                            label = label,
                            selected = miner.dutyPct == pct,
                            onClick = { MinerController.setDutyPct(pct) },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
                if (settings.allowFullCpuUsage && miner.maxAllowedThreads > 1) {
                    val threadChoices = listOf(1, 2, 4, miner.maxAllowedThreads)
                        .filter { it in 1..miner.maxAllowedThreads }
                        .distinct()
                        .sorted()
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text("Threads", style = MaterialTheme.typography.labelSmall, color = UpowColors.Muted)
                        threadChoices.forEach { tc ->
                            SelectablePillChip(
                                label = "${tc}T",
                                selected = miner.threadCount == tc,
                                onClick = { MinerController.setThreadCount(tc) },
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }
                } else if (!settings.allowFullCpuUsage) {
                    Text(
                        "100% CPU & multi-thread controls are locked. Enable \"Allow 100% CPU & Multi-Thread\" in Settings to unlock.",
                        style = MaterialTheme.typography.labelSmall,
                        color = UpowColors.Subtle,
                    )
                }
            }
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                MetricBox(
                    label = if (onPower) "Power" else "Battery",
                    value = batteryText,
                    valueColor = batteryColor,
                    modifier = Modifier.weight(1f),
                )
                MetricBox(
                    label = "Temp",
                    value = if (miner.safety.tempCelsius > 0f) String.format(Locale.US, "%.1f°C", miner.safety.tempCelsius) else "Unavailable",
                    valueColor = if (settings.thermalGuardEnabled && miner.safety.tempCelsius >= settings.thermalLimitCelsius) UpowColors.Neg else if (miner.safety.tempCelsius >= settings.thermalLimitCelsius - 4f) UpowColors.Warn else if (miner.safety.tempCelsius <= 0f) UpowColors.Muted else UpowColors.Text,
                    modifier = Modifier.weight(1f),
                )
                MetricBox(
                    label = "Thermal",
                    value = miner.safety.thermalStatus.replaceFirstChar { it.uppercase() },
                    valueColor = when (miner.safety.thermalStatus) {
                        "severe" -> UpowColors.Neg
                        "elevated" -> UpowColors.Warn
                        "unavailable" -> UpowColors.Muted
                        else -> UpowColors.Green
                    },
                    modifier = Modifier.weight(1f),
                )
            }
            val batPolicyText = when {
                !settings.lowBatteryGuardEnabled -> "Low-battery stop disabled in Settings"
                onPower -> "Charging (${miner.safety.pluggedSource}) — low-battery stop bypassed"
                else -> "≤ ${settings.lowBatteryThresholdPct}% battery (on battery only)"
            }
            val thermPolicyText = if (settings.thermalGuardEnabled) "≥ ${settings.thermalLimitCelsius}.0°C / severe thermal" else "thermal guard disabled"
            Text(
                "Active guards: $batPolicyText · $thermPolicyText · low memory.",
                style = MaterialTheme.typography.labelSmall,
                color = UpowColors.Subtle,
            )
        }

        // Opt-in transient background mining
        UpowCard {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Keep mining in background", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                    Text(
                        "Off by default · Current session only",
                        style = MaterialTheme.typography.labelSmall,
                        color = UpowColors.Muted,
                    )
                }
                Switch(
                    checked = miner.backgroundOptIn,
                    onCheckedChange = { enable ->
                        if (enable && !UpowNotifier.hasNotificationPermission(context)) {
                            onRequestNotificationPermission()
                            onPostMessage("Allow notifications to keep mining visible in the background.")
                        } else {
                            MinerController.setBackgroundOptIn(context, enable)
                        }
                    },
                )
            }
            Text(
                "Uses a quiet ongoing notification with an instant Stop button. Increases CPU heat and battery drain. Never restarts automatically after reboot, force-stop, or task dismissal. OS power savers may still suspend the worker.",
                style = MaterialTheme.typography.bodySmall,
                color = UpowColors.Subtle,
            )
        }

        // Fixed last event slot + expandable history & diagnostics
        UpowCard {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { showEventHistory = !showEventHistory },
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Last event", style = MaterialTheme.typography.labelMedium, color = UpowColors.Subtle)
                    Text(
                        text = miner.lastEvent,
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Text,
                        maxLines = 2,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                Icon(UpowIcons.ExpandMore, contentDescription = "Toggle event history", tint = UpowColors.Muted, modifier = Modifier.size(18.dp))
            }
            AnimatedVisibility(visible = showEventHistory) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    HorizontalDivider(color = UpowColors.Line, modifier = Modifier.padding(vertical = 4.dp))
                    if (miner.events.isEmpty()) {
                        Text("No session events yet.", style = MaterialTheme.typography.bodySmall, color = UpowColors.Subtle)
                    } else {
                        miner.events.take(15).forEach { e ->
                            Text(
                                text = "[${timeFmt.format(Date(e.timestampMs))}] ${e.message}",
                                style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                                color = when (e.level) {
                                    "ok" -> UpowColors.Green
                                    "warn" -> UpowColors.Warn
                                    "error" -> UpowColors.Neg
                                    else -> UpowColors.Muted
                                },
                            )
                        }
                    }
                }
            }

            HorizontalDivider(color = UpowColors.Line)
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { showDetails = !showDetails },
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Details & diagnostics", style = MaterialTheme.typography.labelLarge, color = UpowColors.Muted)
                Icon(UpowIcons.ExpandMore, contentDescription = "Toggle details", tint = UpowColors.Muted, modifier = Modifier.size(18.dp))
            }
            AnimatedVisibility(visible = showDetails) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    KeyValueRow("Attempts", "${miner.attempts}")
                    KeyValueRow("Blocks / accepted shares", "${miner.found} / ${miner.accepted}")
                    KeyValueRow("Rejected shares", "${miner.stale}")
                    KeyValueRow("Unacknowledged shares", "${miner.unresolved}")
                    KeyValueRow("Last stop reason", miner.lastStopReason)
                    KeyValueRow("Pool", miner.providerUrl.ifBlank { selectedServer.ifBlank { "Unavailable" } }, monospace = true)
                    Text(
                        "Session H/s measures this phone only. Network hashrate is estimated separately on the explorer.",
                        style = MaterialTheme.typography.labelSmall,
                        color = UpowColors.Subtle,
                    )
                }
            }
        }
        Spacer(Modifier.height(12.dp))
    }
}
