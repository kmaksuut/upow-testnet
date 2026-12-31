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
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(
    ui: AppUiState,
    appState: UpowAppState,
    onRequestNotificationPermission: () -> Unit,
    onClose: () -> Unit,
) {
    val context = LocalContext.current
    var urlInput by remember(ui.gatewayUrl) { mutableStateOf(ui.gatewayUrl) }
    var readTok by remember(ui.gatewayReadToken) { mutableStateOf(ui.gatewayReadToken) }
    var subTok by remember(ui.gatewaySubmitToken) { mutableStateOf(ui.gatewaySubmitToken) }
    var workTok by remember(ui.gatewayWorkToken) { mutableStateOf(ui.gatewayWorkToken) }
    var showTokens by remember { mutableStateOf(false) }
    var profileJson by remember(ui.profile.rawJson) { mutableStateOf(ui.profile.rawJson) }
    var updateBusy by remember { mutableStateOf(false) }
    var stagedUpdate by remember { mutableStateOf(StagedUpdateState()) }
    var updateStatus by remember { mutableStateOf("") }
    val mainHandler = remember { Handler(Looper.getMainLooper()) }
    val notifEnabled = UpowNotifier.hasNotificationPermission(context)

    Scaffold(
        containerColor = UpowColors.Canvas,
        topBar = {
            TopAppBar(
                colors = TopAppBarDefaults.topAppBarColors(containerColor = UpowColors.Bar),
                title = { Text("Settings", color = UpowColors.Text) },
                actions = {
                    TextButton(onClick = onClose) {
                        Text("Done", color = UpowColors.Accent)
                    }
                },
            )
        },
    ) { innerPadding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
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
}
