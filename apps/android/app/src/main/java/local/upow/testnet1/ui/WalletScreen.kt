package local.upow.testnet1.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import local.upow.testnet1.data.TransferMode
import local.upow.testnet1.data.WalletAccountItem
import local.upow.testnet1.qr.QrCodeBitmap
import local.upow.testnet1.theme.MonoStyle
import local.upow.testnet1.theme.UpowColors
import local.upow.testnet1.theme.UpowIcons

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WalletScreen(
    ui: AppUiState,
    appState: UpowAppState,
    initialShowQr: Boolean,
    onConsumeShowQr: () -> Unit,
    onPickBackupFile: () -> Unit,
    onUseForMining: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val scroll = rememberScrollState()
    var showQrSheet by remember { mutableStateOf(false) }
    var showCreateDialog by remember { mutableStateOf(false) }
    var showWatchDialog by remember { mutableStateOf(false) }
    var showBackupDialog by remember { mutableStateOf(false) }
    var showImportDialog by remember { mutableStateOf(false) }
    var showAddressExpanded by remember { mutableStateOf(false) }
    var showAccountPicker by remember { mutableStateOf(false) }

    LaunchedEffect(initialShowQr) {
        if (initialShowQr && ui.activeAccount != null) {
            showQrSheet = true
            onConsumeShowQr()
        }
    }

    val acct = ui.activeAccount

    Column(
        modifier = modifier
            .verticalScroll(scroll)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        // Active account selector & address card
        UpowCard {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Accounts", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    TextButton(onClick = { showWatchDialog = true }) {
                        Text("+ Watch-only", color = UpowColors.Info)
                    }
                    TextButton(onClick = { showCreateDialog = true }) {
                        Text("+ New", color = UpowColors.Accent)
                    }
                }
            }

            if (acct == null) {
                Text(
                    "No accounts yet. Create an encrypted ML-DSA-44 wallet on this device or add a watch-only ut21 address.",
                    style = MaterialTheme.typography.bodySmall,
                    color = UpowColors.Muted,
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    PrimaryActionButton("Create wallet", { showCreateDialog = true }, modifier = Modifier.weight(1f))
                    SecondaryActionButton("Watch-only", { showWatchDialog = true }, modifier = Modifier.weight(1f))
                }
            } else {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(12.dp))
                        .background(UpowColors.Raised)
                        .clickable { showAccountPicker = true }
                        .padding(12.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(acct.label, style = MaterialTheme.typography.titleMedium, color = UpowColors.Text, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            StatusPill(
                                text = if (acct.isWatchOnly) "Watch-only" else "Encrypted",
                                tone = if (acct.isWatchOnly) PillTone.INFO else PillTone.GREEN,
                            )
                        }
                        Text(
                            text = "${ui.accounts.size} saved · Tap to switch",
                            style = MaterialTheme.typography.labelSmall,
                            color = UpowColors.Subtle,
                        )
                    }
                    Icon(UpowIcons.ExpandMore, contentDescription = "Switch account", tint = UpowColors.Muted)
                }

                // Address box
                SelectionContainer {
                    Text(
                        text = if (showAddressExpanded || acct.address.length <= 44) acct.address else "${acct.address.take(22)}…${acct.address.takeLast(14)}",
                        style = MonoStyle.copy(fontSize = MaterialTheme.typography.bodySmall.fontSize),
                        color = UpowColors.Text,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(UpowColors.Bar)
                            .clickable { showAddressExpanded = !showAddressExpanded }
                            .padding(12.dp),
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    SecondaryActionButton(
                        label = "Copy",
                        icon = UpowIcons.Copy,
                        onClick = {
                            copyToClipboard(context, "U-PoW address", acct.address)
                            appState.postMessage("Address copied.")
                        },
                        modifier = Modifier
                            .weight(1f)
                            .semantics { contentDescription = "Copy address for ${acct.label}" },
                    )
                    SecondaryActionButton(
                        label = "QR",
                        icon = UpowIcons.QrCode,
                        onClick = { showQrSheet = true },
                        modifier = Modifier.weight(1f),
                    )
                    SecondaryActionButton(
                        label = "Mine",
                        icon = UpowIcons.Miner,
                        onClick = { onUseForMining(acct.address) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }

        // Transfer Studio
        if (acct != null) {
            UpowCard {
                Text("Transfer Studio", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                val readiness = ui.spendReadiness
                if (acct.isWatchOnly) {
                    NoticeBanner(
                        tone = PillTone.INFO,
                        title = "Watch-only account",
                        body = "Private keys are not stored on this device. Switch to a signing wallet to send, multi-send, or burn.",
                    )
                } else {
                    if (ui.journalError != null) {
                        NoticeBanner(
                            tone = PillTone.NEG,
                            title = "Journal requires attention",
                            body = ui.journalError,
                        )
                    } else if (!readiness.ready && readiness.reasonCode != "busy") {
                        NoticeBanner(
                            tone = PillTone.WARN,
                            title = "Spending paused",
                            body = readiness.userMessage,
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        TransferMode.entries.forEach { mode ->
                            SelectablePillChip(
                                label = mode.label,
                                selected = ui.transferMode == mode,
                                onClick = { appState.setTransferMode(mode) },
                                modifier = Modifier.weight(1f),
                            )
                        }
                    }

                    when (ui.transferMode) {
                        TransferMode.SEND -> {
                            OutlinedTextField(
                                value = ui.sendRecipient,
                                onValueChange = appState::setSendRecipient,
                                label = { Text("Recipient address (ut21…)") },
                                textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.bodySmall.fontSize),
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                OutlinedTextField(
                                    value = ui.sendAmount,
                                    onValueChange = appState::setSendAmount,
                                    label = { Text("Amount (UPOW)") },
                                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                                    singleLine = true,
                                    modifier = Modifier.weight(1f),
                                )
                                SecondaryActionButton(
                                    label = "Max",
                                    enabled = readiness.ready,
                                    onClick = appState::fillMaxAmount,
                                )
                            }
                        }

                        TransferMode.MULTI_SEND -> {
                            Text(
                                "Send to multiple ut21 recipients in one atomic ML-DSA-44 transaction.",
                                style = MaterialTheme.typography.bodySmall,
                                color = UpowColors.Muted,
                            )
                            ui.multiSendRows.forEachIndexed { idx, row ->
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                        OutlinedTextField(
                                            value = row.address,
                                            onValueChange = { appState.updateMultiRow(row.id, address = it) },
                                            label = { Text("Recipient #${idx + 1} (ut21…)") },
                                            textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.bodySmall.fontSize),
                                            singleLine = true,
                                            modifier = Modifier.fillMaxWidth(),
                                        )
                                        OutlinedTextField(
                                            value = row.amount,
                                            onValueChange = { appState.updateMultiRow(row.id, amount = it) },
                                            label = { Text("Amount (UPOW)") },
                                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                                            singleLine = true,
                                            modifier = Modifier.fillMaxWidth(),
                                        )
                                    }
                                    if (ui.multiSendRows.size > 1) {
                                        IconButton(onClick = { appState.removeMultiRow(row.id) }) {
                                            Icon(UpowIcons.Trash, contentDescription = "Remove recipient ${idx + 1}", tint = UpowColors.Neg)
                                        }
                                    }
                                }
                                if (idx < ui.multiSendRows.lastIndex) HorizontalDivider(color = UpowColors.Line)
                            }
                            SecondaryActionButton(
                                label = "Add recipient",
                                icon = UpowIcons.Plus,
                                onClick = appState::addMultiRow,
                                modifier = Modifier.fillMaxWidth(),
                            )
                        }

                        TransferMode.BURN -> {
                            NoticeBanner(
                                tone = PillTone.WARN,
                                title = "Irreversible protocol burn",
                                body = "Burned units are permanently destroyed with zero recipient output. Network fee is paid separately.",
                            )
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                OutlinedTextField(
                                    value = ui.burnAmount,
                                    onValueChange = appState::setBurnAmount,
                                    label = { Text("Burn amount (UPOW)") },
                                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                                    singleLine = true,
                                    modifier = Modifier.weight(1f),
                                )
                                SecondaryActionButton(
                                    label = "Max",
                                    enabled = readiness.ready,
                                    onClick = appState::fillMaxAmount,
                                )
                            }
                        }
                    }

                    Spacer(Modifier.height(4.dp))
                    PrimaryActionButton(
                        label = if (ui.walletBusy) "Preparing…" else "Review ${ui.transferMode.label.lowercase()}",
                        enabled = readiness.ready,
                        onClick = appState::prepareTransfer,
                        icon = if (ui.transferMode == TransferMode.BURN) UpowIcons.Flame else UpowIcons.Send,
                        containerColor = if (ui.transferMode == TransferMode.BURN) UpowColors.Warn else UpowColors.Accent,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        }

        // Backup & Recovery
        UpowCard {
            Text("Backup & Recovery", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
            Text(
                "Create or restore encrypted UPOW-REC-v1 backups compatible between Android and Desktop. Keep your backup password safe.",
                style = MaterialTheme.typography.bodySmall,
                color = UpowColors.Muted,
            )
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                SecondaryActionButton(
                    label = "Back up",
                    icon = UpowIcons.Key,
                    enabled = acct != null && !acct.isWatchOnly,
                    onClick = { showBackupDialog = true },
                    modifier = Modifier.weight(1f),
                )
                SecondaryActionButton(
                    label = "Import code",
                    onClick = { showImportDialog = true },
                    modifier = Modifier.weight(1f),
                )
            }
            SecondaryActionButton(
                label = "Choose encrypted .wallet.json file",
                onClick = onPickBackupFile,
                modifier = Modifier.fillMaxWidth(),
            )
        }
        Spacer(Modifier.height(12.dp))
    }

    // Account picker bottom sheet
    if (showAccountPicker) {
        ModalBottomSheet(
            onDismissRequest = { showAccountPicker = false },
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            containerColor = UpowColors.Surface,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 20.dp)
                    .padding(bottom = 28.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("Select account", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                ui.accounts.forEach { item ->
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(if (item.isActive) UpowColors.AccentSoft else UpowColors.Raised)
                            .clickable {
                                appState.selectAccount(item.id)
                                showAccountPicker = false
                            }
                            .padding(12.dp),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                                Text(item.label, style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                                if (item.isWatchOnly) StatusPill("Watch-only", PillTone.INFO)
                                if (item.isActive) StatusPill("Active", PillTone.ACCENT)
                            }
                            Text(
                                "${item.address.take(18)}…${item.address.takeLast(10)}",
                                style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                                color = UpowColors.Muted,
                            )
                        }
                        if (item.isWatchOnly) {
                            IconButton(onClick = { appState.removeWatchOnlyAccount(item.id) }) {
                                Icon(UpowIcons.Trash, contentDescription = "Remove watch-only account ${item.label}", tint = UpowColors.Neg)
                            }
                        }
                    }
                }
            }
        }
    }

    // Receive QR Bottom Sheet
    if (showQrSheet && acct != null) {
        val qrBitmap = remember(acct.address) {
            runCatching { QrCodeBitmap.generateImageBitmap(acct.address, 512) }.getOrNull()
        }
        ModalBottomSheet(
            onDismissRequest = { showQrSheet = false },
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            containerColor = UpowColors.Surface,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 24.dp)
                    .padding(bottom = 30.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text("Receive UPOW", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                Text("${acct.label} · UPOW-TESTNET-2", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                if (qrBitmap != null) {
                    Box(
                        modifier = Modifier
                            .size(220.dp)
                            .clip(RoundedCornerShape(16.dp))
                            .background(Color.White)
                            .padding(10.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Image(bitmap = qrBitmap, contentDescription = "QR code for ${acct.address}", modifier = Modifier.size(200.dp))
                    }
                }
                SelectionContainer {
                    Text(
                        text = acct.address,
                        style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                        color = UpowColors.Text,
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(UpowColors.Bar)
                            .padding(12.dp),
                    )
                }
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    PrimaryActionButton(
                        label = "Copy",
                        icon = UpowIcons.Copy,
                        onClick = {
                            copyToClipboard(context, "U-PoW address", acct.address)
                            appState.postMessage("Address copied.")
                        },
                        modifier = Modifier.weight(1f),
                    )
                    SecondaryActionButton(
                        label = "Share",
                        icon = UpowIcons.Share,
                        onClick = {
                            val sendIntent = Intent(Intent.ACTION_SEND).apply {
                                type = "text/plain"
                                putExtra(Intent.EXTRA_TEXT, acct.address)
                            }
                            runCatching {
                                context.startActivity(Intent.createChooser(sendIntent, "Share U-PoW address"))
                            }.onFailure {
                                appState.postMessage("No share handler available.")
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }

    // Explicit Review & Approval Bottom Sheet
    val draft = ui.pendingDraft
    if (draft != null && acct != null) {
        val isSealed = remember(acct.id) { appState.isAccountKeystoreSealed(acct) }
        var manualPass by remember(draft.rawPreviewJson) { mutableStateOf("") }
        ModalBottomSheet(
            onDismissRequest = appState::dismissDraft,
            sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
            containerColor = UpowColors.Surface,
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 20.dp)
                    .padding(bottom = 28.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text("Review & approve", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                NoticeBanner(
                    tone = if (draft.intent == "burn") PillTone.WARN else PillTone.INFO,
                    title = "Signed locally on this device · ${draft.intent.uppercase().replace('_', '-')}",
                    body = "UTXOs reported by ${draft.sourceNodeId} at tip #${draft.tipHeight}. Verify every figure before approving.",
                )
                draft.outputs.forEachIndexed { idx, out ->
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(10.dp))
                            .background(UpowColors.Raised)
                            .padding(10.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = "Output #${idx + 1} · ${out.amount} UPOW",
                            style = MaterialTheme.typography.labelLarge,
                            color = UpowColors.Text,
                        )
                        SelectionContainer {
                            Text(
                                text = out.address,
                                style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                                color = UpowColors.Muted,
                            )
                        }
                    }
                }
                HorizontalDivider(color = UpowColors.Line)
                KeyValueRow("Network", "UPOW-TESTNET-2")
                KeyValueRow("Recipients total", "${draft.amount} UPOW")
                KeyValueRow("Exact fee", "${draft.fee} UPOW")
                KeyValueRow("Protocol burn", "${draft.burn} UPOW", valueColor = if (draft.intent == "burn") UpowColors.Warn else UpowColors.Text)
                KeyValueRow("Change returned", "${draft.change} UPOW")
                KeyValueRow("Total debited", "${draft.totalDebited} UPOW", valueColor = UpowColors.Accent)
                KeyValueRow("Inputs used", "${draft.inputCount}")

                if (!isSealed) {
                    OutlinedTextField(
                        value = manualPass,
                        onValueChange = { manualPass = it },
                        label = { Text("Wallet password") },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                } else {
                    Text(
                        "Protected by Android Keystore. Optionally leave password blank.",
                        style = MaterialTheme.typography.labelSmall,
                        color = UpowColors.Green,
                    )
                }
                val isBurnDraft = draft.intent == "burn"
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    SecondaryActionButton("Cancel", appState::dismissDraft, modifier = Modifier.weight(1f))
                    PrimaryActionButton(
                        label = if (isBurnDraft) "Sign & burn" else "Sign & send",
                        icon = if (isBurnDraft) UpowIcons.Flame else UpowIcons.Check,
                        enabled = ui.spendReadiness.ready,
                        containerColor = if (isBurnDraft) UpowColors.Warn else UpowColors.Accent,
                        onClick = { appState.signAndBroadcastDraft(manualPass) },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }

    // Transfer Receipt Dialog
    val receipt = ui.latestReceipt
    if (receipt != null) {
        AlertDialog(
            onDismissRequest = appState::dismissReceipt,
            containerColor = UpowColors.Surface,
            title = {
                Text(
                    when (receipt.status) {
                        "accepted" -> "Submitted to mempool"
                        "rate_limited" -> "Rate limited (retry soon)"
                        "unknown" -> "Submission uncertain"
                        else -> "Submission rejected"
                    },
                    color = UpowColors.Text,
                )
            },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(receipt.message, style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                    KeyValueRow("Intent", receipt.intent)
                    KeyValueRow("Amount", "${receipt.amount} UPOW")
                    KeyValueRow("Fee", "${receipt.fee} UPOW")
                    KeyValueRow("Burn", "${receipt.burn} UPOW")
                    SelectionContainer {
                        Text(
                            receipt.txid,
                            style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                            color = UpowColors.Text,
                        )
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    copyToClipboard(context, "TxID", receipt.txid)
                    appState.postMessage("TxID copied.")
                }) { Text("Copy TxID", color = UpowColors.Accent) }
            },
            dismissButton = {
                Row {
                    if (receipt.canRetry) {
                        val nowMs = System.currentTimeMillis()
                        val waitSecs = if (nowMs < receipt.retryNotBeforeMs) {
                            ((receipt.retryNotBeforeMs - nowMs + 999L) / 1000L)
                        } else 0L
                        val retryEnabled = ui.spendReadiness.ready && waitSecs == 0L
                        TextButton(
                            enabled = retryEnabled,
                            onClick = appState::retryLatestReceipt,
                        ) {
                            Text(
                                if (waitSecs > 0L) "Retry in ${waitSecs}s" else "Retry",
                                color = if (retryEnabled) UpowColors.Warn else UpowColors.Subtle,
                            )
                        }
                    }
                    TextButton(onClick = appState::dismissReceipt) {
                        Text("Close", color = UpowColors.Muted)
                    }
                }
            },
        )
    }

    // Backup export dialog
    if (ui.backupExportCode != null) {
        AlertDialog(
            onDismissRequest = appState::dismissBackupExport,
            containerColor = UpowColors.Surface,
            title = { Text("UPOW-REC-v1 backup ready", color = UpowColors.Text) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        "File: ${ui.backupExportPath ?: "text only"}\n\nStore this encrypted code and its password safely.",
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Muted,
                    )
                    SelectionContainer {
                        Text(
                            ui.backupExportCode,
                            style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                            color = UpowColors.Text,
                        )
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    copyToClipboard(context, "UPOW-REC-v1", ui.backupExportCode, sensitive = true)
                    appState.postMessage("Recovery code copied.")
                }) { Text("Copy code", color = UpowColors.Accent) }
            },
            dismissButton = {
                TextButton(onClick = appState::dismissBackupExport) { Text("Close", color = UpowColors.Muted) }
            },
        )
    }

    // Create account dialog
    if (showCreateDialog) {
        var label by remember { mutableStateOf("") }
        var pass by remember { mutableStateOf("") }
        var err by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showCreateDialog = false },
            containerColor = UpowColors.Surface,
            title = { Text("Create encrypted wallet", color = UpowColors.Text) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Keys stay on this device (ML-DSA-44). Leave password blank to use Android Keystore.", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                    OutlinedTextField(value = label, onValueChange = { label = it }, label = { Text("Account label") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = pass, onValueChange = { pass = it }, label = { Text("Password (optional, 8+ chars)") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                    if (err.isNotEmpty()) Text(err, style = MaterialTheme.typography.bodySmall, color = UpowColors.Neg)
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    appState.createAccount(label, pass) { ok, msg ->
                        if (ok) showCreateDialog = false else err = msg
                    }
                }) { Text("Create", color = UpowColors.Accent) }
            },
            dismissButton = { TextButton(onClick = { showCreateDialog = false }) { Text("Cancel", color = UpowColors.Muted) } },
        )
    }

    // Watch-only dialog
    if (showWatchDialog) {
        var label by remember { mutableStateOf("") }
        var addr by remember { mutableStateOf("") }
        var err by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showWatchDialog = false },
            containerColor = UpowColors.Surface,
            title = { Text("Add watch-only address", color = UpowColors.Text) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Track balance and history without storing private keys on this device.", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                    OutlinedTextField(value = label, onValueChange = { label = it }, label = { Text("Label") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = addr, onValueChange = { addr = it }, label = { Text("ut21… address") }, textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.bodySmall.fontSize), singleLine = true, modifier = Modifier.fillMaxWidth())
                    if (err.isNotEmpty()) Text(err, style = MaterialTheme.typography.bodySmall, color = UpowColors.Neg)
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    appState.addWatchOnlyAccount(label, addr) { ok, msg ->
                        if (ok) showWatchDialog = false else err = msg
                    }
                }) { Text("Add", color = UpowColors.Accent) }
            },
            dismissButton = { TextButton(onClick = { showWatchDialog = false }) { Text("Cancel", color = UpowColors.Muted) } },
        )
    }

    // Backup dialog
    if (showBackupDialog && acct != null) {
        val isSealed = remember(acct.id) { appState.isAccountKeystoreSealed(acct) }
        var curPass by remember { mutableStateOf("") }
        var bakPass by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showBackupDialog = false },
            containerColor = UpowColors.Surface,
            title = { Text("Encrypt wallet backup", color = UpowColors.Text) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Keep both the exported code/file and backup password safe.", style = MaterialTheme.typography.bodySmall, color = UpowColors.Warn)
                    OutlinedTextField(
                        value = curPass,
                        onValueChange = { curPass = it },
                        label = { Text(if (isSealed) "Current password (blank for Keystore)" else "Current password") },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = bakPass,
                        onValueChange = { bakPass = it },
                        label = { Text("New backup password (8+ chars)") },
                        visualTransformation = PasswordVisualTransformation(),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    showBackupDialog = false
                    appState.exportBackup(curPass, bakPass)
                }) { Text("Create backup", color = UpowColors.Accent) }
            },
            dismissButton = { TextButton(onClick = { showBackupDialog = false }) { Text("Cancel", color = UpowColors.Muted) } },
        )
    }

    // Import recovery code dialog
    if (showImportDialog) {
        var code by remember { mutableStateOf("") }
        var recPass by remember { mutableStateOf("") }
        var label by remember { mutableStateOf("") }
        var localPass by remember { mutableStateOf("") }
        AlertDialog(
            onDismissRequest = { showImportDialog = false },
            containerColor = UpowColors.Surface,
            title = { Text("Import recovery code", color = UpowColors.Text) },
            text = {
                Column(modifier = Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(value = code, onValueChange = { code = it }, label = { Text("UPOW-REC-v1:… or JSON") }, textStyle = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize), maxLines = 4, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = recPass, onValueChange = { recPass = it }, label = { Text("Backup password") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = label, onValueChange = { label = it }, label = { Text("Account label") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(value = localPass, onValueChange = { localPass = it }, label = { Text("Device password (blank for Keystore)") }, visualTransformation = PasswordVisualTransformation(), singleLine = true, modifier = Modifier.fillMaxWidth())
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    showImportDialog = false
                    appState.importBackup(code, recPass, label, localPass)
                }) { Text("Restore", color = UpowColors.Accent) }
            },
            dismissButton = { TextButton(onClick = { showImportDialog = false }) { Text("Cancel", color = UpowColors.Muted) } },
        )
    }
}

private fun copyToClipboard(context: Context, label: String, value: String, sensitive: Boolean = false) {
    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
    val clip = ClipData.newPlainText(label, value)
    if (sensitive && android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.TIRAMISU) {
        clip.description.extras = android.os.PersistableBundle().apply {
            putBoolean(android.content.ClipDescription.EXTRA_IS_SENSITIVE, true)
        }
    }
    cm.setPrimaryClip(clip)
}
