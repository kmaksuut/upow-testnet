package local.upow.testnet1

import android.Manifest
import android.content.Intent
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.NavigationRailItemDefaults
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import local.upow.testnet1.data.TransferMode
import local.upow.testnet1.miner.MinerController
import local.upow.testnet1.notifications.UpowNotifier
import local.upow.testnet1.theme.MonoStyle
import local.upow.testnet1.theme.UpowColors
import local.upow.testnet1.theme.UpowIcons
import local.upow.testnet1.theme.UpowTheme
import local.upow.testnet1.ui.ActivityScreen
import local.upow.testnet1.ui.AppDest
import local.upow.testnet1.ui.MinerScreen
import local.upow.testnet1.ui.OverviewScreen
import local.upow.testnet1.ui.PillTone
import local.upow.testnet1.ui.SettingsScreen
import local.upow.testnet1.ui.StatusPill
import local.upow.testnet1.ui.UpowAppState
import local.upow.testnet1.ui.WalletScreen

class MainActivity : ComponentActivity() {
    private lateinit var appState: UpowAppState
    private val pollHandler = Handler(Looper.getMainLooper())
    private var pollActive = false
    private val importedFileContent = mutableStateOf<String?>(null)
    private val openQrCue = mutableStateOf(false)

    private val openBackupLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument(),
    ) { uri ->
        if (uri == null) return@registerForActivityResult
        Thread {
            val res = runCatching {
                contentResolver.openInputStream(uri)?.use { stream ->
                    val buf = ByteArray(65_537)
                    var size = 0
                    while (size < buf.size) {
                        val n = stream.read(buf, size, buf.size - size)
                        if (n <= 0) break
                        size += n
                    }
                    require(size in 1..65_536) { "Backup file is empty or exceeds 64 KiB." }
                    String(buf, 0, size, Charsets.UTF_8).trimStart('\uFEFF').trim()
                } ?: error("Could not read backup file.")
            }
            pollHandler.post {
                res.onSuccess { importedFileContent.value = it }
                    .onFailure { appState.postMessage(it.message ?: "Could not read backup file.") }
            }
        }.start()
    }

    private val notifPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        if (granted) {
            appState.postMessage("Notifications enabled.")
            MinerController.setBackgroundOptIn(this, true)
        } else {
            appState.postMessage("Notification permission denied; background mining stays off.")
            MinerController.setBackgroundOptIn(this, false)
        }
    }

    private val pollTask = object : Runnable {
        override fun run() {
            if (!pollActive || isFinishing || isDestroyed) return
            MinerController.refreshSafety(applicationContext)
            val secs = appState.ui.value.settings.autoRefreshIntervalSecs
            if (secs > 0 && appState.ui.value.activeAccountId.isNotEmpty() && !appState.ui.value.walletBusy) {
                appState.refreshActiveAccount()
            }
            val delayMs = if (secs > 0) (secs * 1000L).coerceAtLeast(6000L) else 6000L
            pollHandler.postDelayed(this, delayMs)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        UpowNotifier.ensureChannels(applicationContext)

        appState = UpowAppState(applicationContext)
        appState.bootstrap()
        MinerController.refreshSafety(applicationContext)
        handleNotificationIntent(intent)

        setContent {
            UpowTheme {
                val ui by appState.ui.collectAsStateWithLifecycle()
                val miner by MinerController.state.collectAsStateWithLifecycle()
                val showQr by openQrCue
                val pendingFile by importedFileContent

                LaunchedEffect(ui.settings.keepScreenAwakeWhileMining, miner.isRunning) {
                    if (ui.settings.keepScreenAwakeWhileMining && miner.isRunning) {
                        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    } else {
                        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                    }
                }

                UpowRootApp(
                    ui = ui,
                    miner = miner,
                    appState = appState,
                    openQr = showQr,
                    onConsumeOpenQr = { openQrCue.value = false },
                    onOpenQr = { openQrCue.value = true },
                    onPickBackupFile = {
                        runCatching { openBackupLauncher.launch(arrayOf("*/*")) }
                            .onFailure { appState.postMessage("Could not open file picker.") }
                    },
                    onRequestNotificationPermission = {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                            notifPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                        } else {
                            appState.postMessage("Enable notifications in Android system settings.")
                        }
                    },
                )

                if (pendingFile != null) {
                    var recPass by remember(pendingFile) { mutableStateOf("") }
                    var label by remember(pendingFile) { mutableStateOf("") }
                    var localPass by remember(pendingFile) { mutableStateOf("") }
                    AlertDialog(
                        onDismissRequest = { importedFileContent.value = null },
                        containerColor = UpowColors.Surface,
                        title = { Text("Import encrypted backup", color = UpowColors.Text) },
                        text = {
                            Column(
                                modifier = Modifier.verticalScroll(rememberScrollState()),
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text("File loaded (${pendingFile!!.length} chars). Enter its backup password.", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                                OutlinedTextField(value = recPass, onValueChange = { recPass = it }, label = { Text("Backup password") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                                OutlinedTextField(value = label, onValueChange = { label = it }, label = { Text("Account label") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                                OutlinedTextField(value = localPass, onValueChange = { localPass = it }, label = { Text("Device password (blank for Keystore)") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                                Text(pendingFile!!.take(120) + if (pendingFile!!.length > 120) "…" else "", style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize), color = UpowColors.Subtle)
                            }
                        },
                        confirmButton = {
                            TextButton(onClick = {
                                val raw = pendingFile!!
                                importedFileContent.value = null
                                appState.importBackup(raw, recPass, label, localPass)
                            }) { Text("Restore", color = UpowColors.Accent) }
                        },
                        dismissButton = {
                            TextButton(onClick = { importedFileContent.value = null }) { Text("Cancel", color = UpowColors.Muted) }
                        },
                    )
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleNotificationIntent(intent)
    }

    private fun handleNotificationIntent(intent: Intent?) {
        when (intent?.getStringExtra(UpowNotifier.EXTRA_DEST)) {
            "miner" -> appState.navigate(AppDest.MINER)
            "activity" -> appState.navigate(AppDest.ACTIVITY)
        }
    }

    override fun onResume() {
        super.onResume()
        if (!pollActive) {
            pollActive = true
            pollHandler.post(pollTask)
        }
    }

    override fun onPause() {
        pollActive = false
        pollHandler.removeCallbacks(pollTask)
        super.onPause()
    }

    override fun onStop() {
        super.onStop()
        MinerController.onHostStopped(applicationContext)
    }

    override fun onDestroy() {
        pollActive = false
        pollHandler.removeCallbacks(pollTask)
        MinerController.onHostDestroyed(applicationContext, isFinishing, isChangingConfigurations)
        super.onDestroy()
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun UpowRootApp(
    ui: local.upow.testnet1.ui.AppUiState,
    miner: local.upow.testnet1.data.MinerUiState,
    appState: UpowAppState,
    openQr: Boolean,
    onConsumeOpenQr: () -> Unit,
    onOpenQr: () -> Unit,
    onPickBackupFile: () -> Unit,
    onRequestNotificationPermission: () -> Unit,
) {
    val snackbarHostState = remember { SnackbarHostState() }
    LaunchedEffect(ui.snackbarMessage) {
        val msg = ui.snackbarMessage ?: return@LaunchedEffect
        snackbarHostState.showSnackbar(msg)
        appState.consumeSnackbar()
    }

    BackHandler(enabled = ui.activeDest != AppDest.OVERVIEW) {
        appState.navigate(AppDest.OVERVIEW)
    }

    val navIcon = { dest: AppDest ->
        when (dest) {
            AppDest.OVERVIEW -> UpowIcons.Overview
            AppDest.WALLET -> UpowIcons.Wallet
            AppDest.MINER -> UpowIcons.Miner
            AppDest.ACTIVITY -> UpowIcons.Activity
            AppDest.SETTINGS -> UpowIcons.Settings
        }
    }

    BoxWithConstraints(
        modifier = Modifier
            .fillMaxSize()
            .background(UpowColors.Canvas),
    ) {
        val useRail = maxWidth >= 600.dp

        val mainContent: @Composable (Modifier) -> Unit = { mod ->
            Box(
                modifier = mod.fillMaxSize(),
                contentAlignment = Alignment.TopCenter,
            ) {
                val inner = Modifier
                    .fillMaxHeight()
                    .widthIn(max = 760.dp)
                    .fillMaxWidth()
                when (ui.activeDest) {
                    AppDest.OVERVIEW -> OverviewScreen(
                        ui = ui,
                        miner = miner,
                        onToggleHideBalances = appState::toggleHideBalances,
                        onRefresh = appState::refreshActiveAccount,
                        onGoSend = {
                            appState.setTransferMode(TransferMode.SEND)
                            appState.navigate(AppDest.WALLET)
                        },
                        onGoReceive = {
                            onOpenQr()
                            appState.navigate(AppDest.WALLET)
                        },
                        onGoMiner = { appState.navigate(AppDest.MINER) },
                        onGoActivity = { appState.navigate(AppDest.ACTIVITY) },
                        onGoWallet = { appState.navigate(AppDest.WALLET) },
                        onOpenReceipt = {
                            appState.selectActivity(it)
                            appState.navigate(AppDest.ACTIVITY)
                        },
                        modifier = inner,
                    )
                    AppDest.WALLET -> WalletScreen(
                        ui = ui,
                        appState = appState,
                        initialShowQr = openQr,
                        onConsumeShowQr = onConsumeOpenQr,
                        onPickBackupFile = onPickBackupFile,
                        onUseForMining = { addr ->
                            MinerController.setPayoutAddress(addr)
                            appState.navigate(AppDest.MINER)
                            appState.postMessage("Reward address sent to Miner.")
                        },
                        modifier = inner,
                    )
                    AppDest.MINER -> MinerScreen(
                        ui = ui,
                        miner = miner,
                        onRequestNotificationPermission = onRequestNotificationPermission,
                        onPostMessage = appState::postMessage,
                        modifier = inner,
                    )
                    AppDest.ACTIVITY -> ActivityScreen(
                        ui = ui,
                        appState = appState,
                        modifier = inner,
                    )
                    AppDest.SETTINGS -> SettingsScreen(
                        ui = ui,
                        appState = appState,
                        onRequestNotificationPermission = onRequestNotificationPermission,
                        modifier = inner,
                    )
                }
            }
        }

        Scaffold(
            containerColor = UpowColors.Canvas,
            snackbarHost = { SnackbarHost(snackbarHostState) },
            topBar = {
                TopAppBar(
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = UpowColors.Bar),
                    title = {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Image(
                                painter = painterResource(id = R.drawable.upow_mark),
                                contentDescription = "U-PoW logo",
                                modifier = Modifier.size(26.dp),
                            )
                            Spacer(Modifier.width(10.dp))
                            Text(ui.activeDest.label, style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                            Spacer(Modifier.width(8.dp))
                            StatusPill("testnet", PillTone.ACCENT)
                        }
                    },
                )
            },
            bottomBar = {
                if (!useRail) {
                    NavigationBar(
                        containerColor = UpowColors.Bar,
                    ) {
                        AppDest.entries.forEach { dest ->
                            val selected = ui.activeDest == dest
                            NavigationBarItem(
                                selected = selected,
                                onClick = { appState.navigate(dest) },
                                icon = {
                                    Icon(navIcon(dest), contentDescription = dest.label, modifier = Modifier.size(22.dp))
                                },
                                label = { Text(dest.label, style = MaterialTheme.typography.labelSmall, maxLines = 1) },
                                colors = NavigationBarItemDefaults.colors(
                                    selectedIconColor = UpowColors.Accent,
                                    selectedTextColor = UpowColors.Accent,
                                    indicatorColor = UpowColors.AccentSoft,
                                    unselectedIconColor = UpowColors.Muted,
                                    unselectedTextColor = UpowColors.Muted,
                                ),
                            )
                        }
                    }
                }
            },
        ) { innerPadding ->
            if (useRail) {
                Row(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(innerPadding)
                        .imePadding(),
                ) {
                    NavigationRail(containerColor = UpowColors.Bar) {
                        AppDest.entries.forEach { dest ->
                            val selected = ui.activeDest == dest
                            NavigationRailItem(
                                selected = selected,
                                onClick = { appState.navigate(dest) },
                                icon = { Icon(navIcon(dest), contentDescription = dest.label, modifier = Modifier.size(22.dp)) },
                                label = { Text(dest.label, style = MaterialTheme.typography.labelSmall) },
                                colors = NavigationRailItemDefaults.colors(
                                    selectedIconColor = UpowColors.Accent,
                                    selectedTextColor = UpowColors.Accent,
                                    indicatorColor = UpowColors.AccentSoft,
                                    unselectedIconColor = UpowColors.Muted,
                                    unselectedTextColor = UpowColors.Muted,
                                ),
                            )
                        }
                    }
                    mainContent(Modifier.weight(1f))
                }
            } else {
                mainContent(
                    Modifier
                        .fillMaxSize()
                        .padding(innerPadding)
                        .imePadding(),
                )
            }
        }
    }
}
