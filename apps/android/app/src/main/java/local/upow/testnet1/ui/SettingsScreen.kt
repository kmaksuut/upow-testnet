package local.upow.testnet1.ui

import android.content.Intent
import android.net.Uri
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import android.os.Handler
import android.os.Looper
import local.upow.testnet1.BuildConfig
import local.upow.testnet1.data.AppUpdater
import local.upow.testnet1.data.StagedUpdateState
import local.upow.testnet1.data.UpdateStage
import local.upow.testnet1.miner.MinerController
import local.upow.testnet1.notifications.UpowNotifier
import local.upow.testnet1.theme.MonoStyle
import local.upow.testnet1.theme.UpowColors
import local.upow.testnet1.theme.UpowIcons

@Composable
fun SettingsScreen(
    ui: AppUiState,
    appState: UpowAppState,
    onRequestNotificationPermission: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val settings = ui.settings
    var urlInput by remember(ui.gatewayUrl) { mutableStateOf(ui.gatewayUrl) }
    var readTok by remember(ui.gatewayReadToken) { mutableStateOf(ui.gatewayReadToken) }
    var subTok by remember(ui.gatewaySubmitToken) { mutableStateOf(ui.gatewaySubmitToken) }
    var workTok by remember(ui.gatewayWorkToken) { mutableStateOf(ui.gatewayWorkToken) }
    var showTokens by remember { mutableStateOf(false) }
    var profileJson by remember(ui.profile.rawJson) { mutableStateOf(ui.profile.rawJson) }
    var updateBusy by remember { mutableStateOf(false) }
    var stagedUpdate by remember { mutableStateOf(StagedUpdateState()) }
    var updateStatus by remember {
        val pending = AppUpdater.loadPendingHandoffJson(context)
        mutableStateOf(if (pending.isNotBlank()) "Pending update handoff recorded on disk." else "")
    }
    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val notifEnabled = UpowNotifier.hasNotificationPermission(context)

    Column(
        modifier = modifier
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
            // R23: Mining & Power Controls (Direct flavor)
            UpowCard {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Mining & Power Controls", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                    StatusPill(
                        text = if (BuildConfig.MINING_ENABLED) "Opt-in" else "Disabled",
                        tone = if (BuildConfig.MINING_ENABLED) PillTone.ACCENT else PillTone.INFO,
                    )
                }
                if (!BuildConfig.MINING_ENABLED) {
                    Text(
                        "On-device mining and power-guard overrides are disabled in the Play Store build.",
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Muted,
                    )
                } else {
                    Text(
                        "Controls take effect in the Miner tab. Low-battery stop is always bypassed automatically while plugged in or charging.",
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Muted,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Low-battery warning & stop", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Only applies while running on battery (bypassed when charging).", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                        }
                        Switch(
                            checked = settings.lowBatteryGuardEnabled,
                            onCheckedChange = { appState.updateSettings(settings.copy(lowBatteryGuardEnabled = it)) },
                        )
                    }
                    if (settings.lowBatteryGuardEnabled) {
                        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            listOf(10, 15, 20, 30).forEach { pct ->
                                SelectablePillChip(
                                    label = "≤$pct%",
                                    selected = settings.lowBatteryThresholdPct == pct,
                                    onClick = { appState.updateSettings(settings.copy(lowBatteryThresholdPct = pct)) },
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Allow 100% CPU & Multi-Thread", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Unlocks 100% duty and multi-core worker slots in Miner. Increases heat & battery drain.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Warn)
                        }
                        Switch(
                            checked = settings.allowFullCpuUsage,
                            onCheckedChange = { appState.updateSettings(settings.copy(allowFullCpuUsage = it)) },
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Require charger to mine", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Pause automatically when unplugged.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                        }
                        Switch(
                            checked = settings.requireChargingToMine,
                            onCheckedChange = { appState.updateSettings(settings.copy(requireChargingToMine = it)) },
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Auto-resume when plugged in", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Only resumes sessions paused by battery/unplug (never after manual stop).", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                        }
                        Switch(
                            checked = settings.autoResumeOnCharge,
                            onCheckedChange = { appState.updateSettings(settings.copy(autoResumeOnCharge = it)) },
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Thermal protection", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Stops mining above selected battery temperature.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                        }
                        Switch(
                            checked = settings.thermalGuardEnabled,
                            onCheckedChange = { appState.updateSettings(settings.copy(thermalGuardEnabled = it)) },
                        )
                    }
                    if (settings.thermalGuardEnabled) {
                        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            listOf(40, 42, 45, 48).forEach { deg ->
                                SelectablePillChip(
                                    label = "${deg}°C",
                                    selected = settings.thermalLimitCelsius == deg,
                                    onClick = { appState.updateSettings(settings.copy(thermalLimitCelsius = deg)) },
                                    modifier = Modifier.weight(1f),
                                )
                            }
                        }
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Keep screen awake while mining", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Prevents screen sleep during active foreground mining.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                        }
                        Switch(
                            checked = settings.keepScreenAwakeWhileMining,
                            onCheckedChange = { appState.updateSettings(settings.copy(keepScreenAwakeWhileMining = it)) },
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Wi-Fi only mining", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                            Text("Avoid leasing work over metered cellular data.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                        }
                        Switch(
                            checked = settings.wifiOnlyMining,
                            onCheckedChange = { appState.updateSettings(settings.copy(wifiOnlyMining = it)) },
                        )
                    }
                }
            }

            // R23: Optional General App Preferences (Direct & Play flavors)
            UpowCard {
                Text("Preferences", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Hide balances by default", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                        Text("Start with balance values masked on Home & Wallet.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                    }
                    Switch(
                        checked = settings.hideBalancesByDefault,
                        onCheckedChange = { appState.updateSettings(settings.copy(hideBalancesByDefault = it)) },
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Haptic feedback", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                        Text("Subtle touch feedback for key actions.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                    }
                    Switch(
                        checked = settings.hapticFeedbackEnabled,
                        onCheckedChange = { appState.updateSettings(settings.copy(hapticFeedbackEnabled = it)) },
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Redact lockscreen notifications", style = MaterialTheme.typography.bodyMedium, color = UpowColors.Text)
                        Text("Hide transfer amounts and addresses on the lock screen.", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                    }
                    Switch(
                        checked = settings.redactLockscreenNotifications,
                        onCheckedChange = { appState.updateSettings(settings.copy(redactLockscreenNotifications = it)) },
                    )
                }
                Text("Auto-refresh interval", style = MaterialTheme.typography.labelSmall, color = UpowColors.Muted)
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    listOf(0 to "Off", 15 to "15s", 30 to "30s", 60 to "60s").forEach { (sec, label) ->
                        SelectablePillChip(
                            label = label,
                            selected = settings.autoRefreshIntervalSecs == sec,
                            onClick = { appState.updateSettings(settings.copy(autoRefreshIntervalSecs = sec)) },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
                Text("Activity page size", style = MaterialTheme.typography.labelSmall, color = UpowColors.Muted)
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    listOf(10, 25, 50).forEach { sz ->
                        SelectablePillChip(
                            label = "$sz rows",
                            selected = settings.activityPageSize == sz,
                            onClick = { appState.updateSettings(settings.copy(activityPageSize = sz)) },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }

            UpowCard {
                Text("Gateway endpoint", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                Text("Only authorized testnet HTTPS hosts are accepted. Private keys never leave this device.", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                OutlinedTextField(
                    value = urlInput,
                    onValueChange = { urlInput = it },
                    label = { Text("HTTPS Gateway URL") },
                    textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.bodySmall.fontSize),
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { showTokens = !showTokens },
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Optional bearer tokens", style = MaterialTheme.typography.labelLarge, color = UpowColors.Muted)
                    Icon(UpowIcons.ExpandMore, contentDescription = null, tint = UpowColors.Muted)
                }
                AnimatedVisibility(visible = showTokens) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedTextField(value = readTok, onValueChange = { readTok = it }, label = { Text("Read token") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = subTok, onValueChange = { subTok = it }, label = { Text("Submit token") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = workTok, onValueChange = { workTok = it }, label = { Text("Work token") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                    }
                }
                PrimaryActionButton(
                    label = "Save gateway",
                    onClick = { appState.updateGatewayConfig(urlInput, readTok, subTok, workTok) },
                    modifier = Modifier.fillMaxWidth(),
                )
            }

            UpowCard {
                Text("Network profile", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                if (ui.profile.ownerLabel.isNotBlank()) {
                    Text(
                        "${ui.profile.ownerLabel} · v${ui.profile.version} · ${ui.profile.peerCount} archive peers · SHA3 ${ui.profile.shaPrefix}…",
                        style = MaterialTheme.typography.labelSmall,
                        color = UpowColors.Muted,
                    )
                }
                OutlinedTextField(
                    value = profileJson,
                    onValueChange = { profileJson = it },
                    label = { Text("upow-pilot-profile-v1 JSON") },
                    textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                    maxLines = 4,
                    modifier = Modifier.fillMaxWidth(),
                )
                if (ui.profile.feedback.isNotBlank()) {
                    Text(
                        ui.profile.feedback,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (ui.profile.isError) UpowColors.Neg else UpowColors.Green,
                    )
                }
                SecondaryActionButton(
                    label = "Import profile",
                    onClick = { appState.importProfileJson(profileJson) },
                    modifier = Modifier.fillMaxWidth(),
                )
            }

            UpowCard {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Notifications & Privacy", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                    StatusPill(
                        text = if (notifEnabled) "Allowed" else "Denied",
                        tone = if (notifEnabled) PillTone.GREEN else PillTone.WARN,
                    )
                }
                Text(
                    "Incoming transfer amounts and addresses are redacted on the lock screen by default. Ongoing mining notifications are quiet and include an instant Stop button.",
                    style = MaterialTheme.typography.bodySmall,
                    color = UpowColors.Muted,
                )
                if (!notifEnabled) {
                    SecondaryActionButton(
                        label = "Enable notifications",
                        icon = UpowIcons.Bell,
                        onClick = onRequestNotificationPermission,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }

            UpowCard {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("App Updates", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                    StatusPill(
                        text = if (BuildConfig.ALLOW_SELF_UPDATE) "Direct · ML-DSA-87" else "Store-managed",
                        tone = if (BuildConfig.ALLOW_SELF_UPDATE) PillTone.ACCENT else PillTone.INFO,
                    )
                }
                if (!BuildConfig.ALLOW_SELF_UPDATE) {
                    Text(
                        "In-app APK self-updating is disabled in the Play Store flavor. Updates are delivered through the store.",
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Muted,
                    )
                } else {
                    Text(
                        "Separate Check, Download, Verify, and Install steps. Verifies detached ML-DSA-87 release manifests, SHA-384 digests, and Android package archive metadata before launching the installer.",
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Muted,
                    )
                    if (AppUpdater.PINNED_ROOT_KEYS.isEmpty()) {
                        NoticeBanner(
                            tone = PillTone.WARN,
                            title = "Verification fail-closed",
                            body = "No pinned ML-DSA-87 release root keys are embedded in this build yet. Self-install is blocked until release keys are pinned.",
                        )
                    }
                    if (updateStatus.isNotBlank()) {
                        Text(
                            updateStatus,
                            style = MaterialTheme.typography.bodySmall,
                            color = if (stagedUpdate.isError) UpowColors.Warn else UpowColors.Accent,
                        )
                    }
                    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        SecondaryActionButton(
                            label = "Check",
                            enabled = !updateBusy,
                            onClick = {
                                updateBusy = true
                                updateStatus = "Checking GitHub pre-releases…"
                                Thread {
                                    val res = AppUpdater.checkForUpdate(
                                        currentVersion = BuildConfig.VERSION_NAME,
                                        onStatus = { msg -> mainHandler.post { updateStatus = msg } },
                                    )
                                    mainHandler.post {
                                        updateBusy = false
                                        updateStatus = res.message
                                        res.staged?.let { stagedUpdate = it }
                                        appState.postMessage(res.message)
                                    }
                                }.start()
                            },
                            modifier = Modifier.weight(1f),
                        )
                        SecondaryActionButton(
                            label = "Download",
                            enabled = !updateBusy && stagedUpdate.stage == UpdateStage.CHECKED,
                            onClick = {
                                val current = stagedUpdate
                                updateBusy = true
                                updateStatus = "Downloading release artifacts…"
                                Thread {
                                    val res = AppUpdater.downloadUpdate(
                                        context = context.applicationContext,
                                        staged = current,
                                        onStatus = { msg -> mainHandler.post { updateStatus = msg } },
                                    )
                                    mainHandler.post {
                                        updateBusy = false
                                        updateStatus = res.message
                                        res.staged?.let { stagedUpdate = it }
                                        appState.postMessage(res.message)
                                    }
                                }.start()
                            },
                            modifier = Modifier.weight(1f),
                        )
                    }
                    Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        SecondaryActionButton(
                            label = "Verify",
                            enabled = !updateBusy && stagedUpdate.stage == UpdateStage.DOWNLOADED,
                            onClick = {
                                val current = stagedUpdate
                                updateBusy = true
                                updateStatus = "Verifying ML-DSA-87 manifest & SHA-384…"
                                Thread {
                                    val res = AppUpdater.verifyDownloadedUpdate(
                                        context = context.applicationContext,
                                        staged = current,
                                        onStatus = { msg -> mainHandler.post { updateStatus = msg } },
                                    )
                                    mainHandler.post {
                                        updateBusy = false
                                        updateStatus = res.message
                                        res.staged?.let { stagedUpdate = it }
                                        appState.postMessage(res.message)
                                    }
                                }.start()
                            },
                            modifier = Modifier.weight(1f),
                        )
                        PrimaryActionButton(
                            label = "Install",
                            enabled = !updateBusy && stagedUpdate.stage == UpdateStage.VERIFIED,
                            onClick = {
                                val miningNow = MinerController.state.value.isRunning
                                val res = AppUpdater.launchInstaller(
                                    context = context.applicationContext,
                                    staged = stagedUpdate,
                                    isMiningActive = miningNow,
                                )
                                updateStatus = res.message
                                appState.postMessage(res.message)
                            },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }

            UpowCard {
                Text("About U-PoW", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                KeyValueRow("App version", "${BuildConfig.VERSION_NAME} (code ${BuildConfig.VERSION_CODE})")
                KeyValueRow("Package ID", BuildConfig.APPLICATION_ID, monospace = true)
                KeyValueRow("Network", BuildConfig.NETWORK_NAME)
                KeyValueRow("Cryptography", "ML-DSA-44 · SHA3-384")
                KeyValueRow("PoW algorithm", "Argon2d · 128 MiB")
                KeyValueRow("Distribution", BuildConfig.DISTRIBUTION_FLAVOR)
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    SecondaryActionButton(
                        label = "Guide",
                        icon = UpowIcons.ExternalLink,
                        onClick = {
                            runCatching {
                                context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("${ui.gatewayUrl.trimEnd('/')}/guide")))
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )
                    SecondaryActionButton(
                        label = "Whitepaper",
                        icon = UpowIcons.ExternalLink,
                        onClick = {
                            runCatching {
                                context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse("${ui.gatewayUrl.trimEnd('/')}/whitepaper")))
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
            Spacer(Modifier.height(16.dp))
    }
}
