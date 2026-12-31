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
                Text("Solo CPU Miner", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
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
                    Text("Solo CPU Miner", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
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
                PrimaryActionButton(
                    label = "Stop mining",
                    icon = UpowIcons.Stop,
                    containerColor = UpowColors.Neg,
                    contentColor = UpowColors.Text,
                    onClick = { MinerController.stop(context, "user_stop") },
                    modifier = Modifier.fillMaxWidth(),
                )
            } else {
                PrimaryActionButton(
                    label = "Start mining",
                    icon = UpowIcons.Play,
                    enabled = miner.consentGranted,
                    onClick = {
                        val err = MinerController.start(
                            context = context,
                            gatewayBaseUrl = ui.gatewayUrl,
                            allowedHostsCsv = BuildConfig.GATEWAY_HOSTS,
                            workToken = ui.gatewayWorkToken,
                        )
                        if (err != null) onPostMessage(err)
                    },
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        }

        // Device safety & CPU duty cycle
        UpowCard {
            Text("Device Safety & CPU", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                listOf(25 to "Quiet 25%", 50 to "Balanced 50%", 75 to "High 75%").forEach { (pct, label) ->
                    SelectablePillChip(
                        label = label,
                        selected = miner.dutyPct == pct,
                        onClick = { MinerController.setDutyPct(pct) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                MetricBox(
                    label = "Battery",
                    value = if (miner.safety.batteryPct >= 0) "${miner.safety.batteryPct}%" else "Unavailable",
                    valueColor = if (miner.safety.batteryPct in 0..20) UpowColors.Neg else if (miner.safety.batteryPct < 0) UpowColors.Muted else UpowColors.Text,
                    modifier = Modifier.weight(1f),
                )
                MetricBox(
                    label = "Temp",
                    value = if (miner.safety.tempCelsius > 0f) String.format(Locale.US, "%.1f°C", miner.safety.tempCelsius) else "Unavailable",
                    valueColor = if (miner.safety.tempCelsius >= 42f) UpowColors.Neg else if (miner.safety.tempCelsius >= 38f) UpowColors.Warn else if (miner.safety.tempCelsius <= 0f) UpowColors.Muted else UpowColors.Text,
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
            Text(
                "Auto-stop thresholds: ≤ 20% battery, ≥ 42.0°C battery temperature, severe OS thermal status, or low memory.",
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
                    KeyValueRow("Found / Accepted", "${miner.found} / ${miner.accepted}")
                    KeyValueRow("Stale jobs", "${miner.stale}")
                    KeyValueRow("Last stop reason", miner.lastStopReason)
                    KeyValueRow("Work provider", miner.providerUrl.ifBlank { ui.gatewayUrl }, monospace = true)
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
