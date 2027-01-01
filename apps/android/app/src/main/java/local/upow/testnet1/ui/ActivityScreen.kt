package local.upow.testnet1.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import local.upow.testnet1.data.ActivityFilter
import local.upow.testnet1.data.ActivityItem
import local.upow.testnet1.data.transferStage
import local.upow.testnet1.data.TransferStage
import local.upow.testnet1.data.ActivityKind
import local.upow.testnet1.data.filterActivity
import local.upow.testnet1.data.formatUpowAtomic
import local.upow.testnet1.data.groupActivitiesByDate
import local.upow.testnet1.theme.MonoStyle
import local.upow.testnet1.theme.TabularStyle
import local.upow.testnet1.theme.UpowColors
import local.upow.testnet1.theme.UpowIcons
import java.math.BigInteger
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ActivityScreen(
    ui: AppUiState,
    appState: UpowAppState,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val listState = rememberLazyListState()
    val scope = rememberCoroutineScope()

    val filtered by remember(ui.activity, ui.activityFilter, ui.activityQuery) {
        derivedStateOf { filterActivity(ui.activity, ui.activityFilter, ui.activityQuery) }
    }
    val groups by remember(filtered) {
        derivedStateOf { groupActivitiesByDate(filtered) }
    }

    Box(modifier = modifier.fillMaxSize()) {
        Column(modifier = Modifier.fillMaxSize()) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedTextField(
                    value = ui.activityQuery,
                    onValueChange = appState::setActivityQuery,
                    leadingIcon = { Icon(UpowIcons.Search, contentDescription = null, tint = UpowColors.Muted, modifier = Modifier.size(18.dp)) },
                    placeholder = { Text("Search txid, address, height or status") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    ActivityFilter.entries.forEach { f ->
                        SelectablePillChip(
                            label = f.label,
                            selected = ui.activityFilter == f,
                            onClick = { appState.setActivityFilter(f) },
                        )
                    }
                }
                if (!ui.historyComplete && ui.activity.isNotEmpty()) {
                    NoticeBanner(
                        tone = PillTone.WARN,
                        title = "Partial history",
                        body = "Gateway returned the most recent page only. Inspect the explorer for full archive history.",
                    )
                }
                if (ui.balance.isStale && ui.balance.error != null) {
                    NoticeBanner(
                        tone = PillTone.WARN,
                        title = "Offline / stale view",
                        body = ui.balance.error,
                    )
                }
            }

            if (filtered.isEmpty()) {
                Box(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(24.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        text = when {
                            ui.historyLoading -> "Loading activity…"
                            ui.activeAccount == null -> "Create or add an account to view activity."
                            ui.activity.isEmpty() -> "No transactions yet for this account."
                            else -> "No activity matches the active filter."
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = UpowColors.Muted,
                    )
                }
            } else {
                LazyColumn(
                    state = listState,
                    modifier = Modifier.fillMaxSize(),
                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 6.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    groups.forEach { group ->
                        item(key = "hdr:${group.label}") {
                            SectionHeader(group.label, modifier = Modifier.padding(top = 6.dp, bottom = 2.dp))
                        }
                        items(group.items, key = { it.stableKey }) { entry ->
                            ActivityCardRow(
                                item = entry,
                                hideBalances = ui.hideBalances,
                                onClick = { appState.selectActivity(entry) },
                            )
                        }
                    }
                    item {
                        // R13: Server-backed Previous / Next pagination controls (never inventing totals)
                        val pageSize = ui.settings.activityPageSize.coerceAtLeast(1)
                        val canPrev = ui.activityOffset > 0 && !ui.historyLoading
                        val canNext = ui.activityHasMore && ui.activityNextOffset != null && !ui.historyLoading
                        if (canPrev || canNext || ui.activityPage > 1) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 8.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                SecondaryActionButton(
                                    label = "Previous",
                                    enabled = canPrev,
                                    onClick = { appState.loadActivityPage((ui.activityOffset - pageSize).coerceAtLeast(0)) },
                                )
                                Text(
                                    text = "Page ${ui.activityPage} (${ui.activityOffset + 1}–${ui.activityOffset + ui.activity.size})",
                                    style = MaterialTheme.typography.labelSmall.merge(TabularStyle),
                                    color = UpowColors.Muted,
                                )
                                SecondaryActionButton(
                                    label = "Next",
                                    enabled = canNext,
                                    onClick = { ui.activityNextOffset?.let(appState::loadActivityPage) },
                                )
                            }
                        }
                        Spacer(Modifier.height(18.dp))
                    }
                }
            }
        }

        if (ui.hasNewActivityCue && listState.firstVisibleItemIndex > 0) {
            PrimaryActionButton(
                label = "New items · Top",
                onClick = {
                    appState.clearNewActivityCue()
                    scope.launch { listState.animateScrollToItem(0) }
                },
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 128.dp),
            )
        }
    }

    // Full receipt bottom sheet
    val selected = ui.selectedActivity
    if (selected != null) {
        val tsFmt = remember { DateTimeFormatter.ofPattern("yyyy-MM-dd HH:mm:ss z") }
        val localTime = if (selected.timestampUnix > 0L) {
            Instant.ofEpochSecond(selected.timestampUnix).atZone(ZoneId.systemDefault()).format(tsFmt)
        } else {
            "—"
        }
        ModalBottomSheet(
            onDismissRequest = { appState.selectActivity(null) },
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
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        when (selected.kind) {
                            ActivityKind.RECEIVED -> "Received"
                            ActivityKind.SENT -> "Sent"
                            ActivityKind.MINING -> "Block reward"
                            ActivityKind.BURN -> "Protocol burn"
                            ActivityKind.INTERNAL -> "Self-transfer"
                            ActivityKind.PENDING -> selected.transferStage().label
                        },
                        style = MaterialTheme.typography.titleLarge,
                        color = UpowColors.Text,
                    )
                    StatusPill(
                        text = selected.transferStage().label,
                        tone = when (selected.transferStage().label.lowercase()) {
                            "confirmed" -> PillTone.GREEN
                            "immature", "pending", "queued", "unknown" -> PillTone.WARN
                            "dropped", "failed" -> PillTone.NEG
                            else -> PillTone.NEUTRAL
                        },
                    )
                }
                Text(
                    text = "${if (selected.netAtomic >= BigInteger.ZERO) "+" else ""}${formatUpowAtomic(selected.netAtomic)} UPOW",
                    style = MaterialTheme.typography.headlineSmall.merge(TabularStyle),
                    color = if (selected.kind == ActivityKind.BURN) UpowColors.Warn else if (selected.netAtomic > BigInteger.ZERO) UpowColors.Green else UpowColors.Text,
                )
                HorizontalDivider(color = UpowColors.Line)
                KeyValueRow("Block height", selected.blockHeight?.let { "#$it" } ?: "Unconfirmed")
                KeyValueRow("Confirmations", "${selected.confirmations}")
                if (selected.transferStage() in setOf(TransferStage.PENDING, TransferStage.RESTORED)) {
                    Text("Zero confirmations. Funds can still be replaced or removed before inclusion.", color = UpowColors.Warn)
                }
                if (selected.kind == ActivityKind.MINING) {
                    selected.blockHeight?.let { KeyValueRow("Earliest spend block", "#" + (it + 100L)) }
                }
                KeyValueRow(if (selected.isFirstObservation) "First observed" else "Time", localTime)
                KeyValueRow("Fee", "${formatUpowAtomic(selected.feeAtomic)} UPOW")
                KeyValueRow("Burn", "${formatUpowAtomic(selected.burnAtomic)} UPOW")
                if (selected.summary.isNotBlank()) KeyValueRow("Counterparty", selected.summary, monospace = true)
                KeyValueRow("Source", if (selected.source == "journal") "Local journal" else "Gateway (unverified)")
                Text("Transaction ID", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                SelectionContainer {
                    Text(
                        selected.txid,
                        style = MonoStyle.copy(fontSize = MaterialTheme.typography.labelSmall.fontSize),
                        color = UpowColors.Text,
                    )
                }
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    SecondaryActionButton(
                        label = "Copy TxID",
                        icon = UpowIcons.Copy,
                        onClick = {
                            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            cm?.setPrimaryClip(ClipData.newPlainText("TxID", selected.txid))
                            appState.postMessage("TxID copied.")
                        },
                        modifier = Modifier.weight(1f),
                    )
                    PrimaryActionButton(
                        label = "Explorer",
                        icon = UpowIcons.ExternalLink,
                        onClick = {
                            val url = "${ui.gatewayUrl.trimEnd('/')}/explorer?q=${selected.txid}"
                            runCatching { context.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
                        },
                        modifier = Modifier.weight(1f),
                    )
                }
            }
        }
    }
}

@Composable
private fun ActivityCardRow(
    item: ActivityItem,
    hideBalances: Boolean,
    onClick: () -> Unit,
) {
    val (title, icon, tint) = when (item.kind) {
        ActivityKind.RECEIVED -> Triple("Received", UpowIcons.Receive, UpowColors.Green)
        ActivityKind.SENT -> Triple("Sent", UpowIcons.Send, UpowColors.Text)
        ActivityKind.MINING -> Triple("Block reward", UpowIcons.Miner, UpowColors.Accent)
        ActivityKind.BURN -> Triple("Protocol burn", UpowIcons.Flame, UpowColors.Warn)
        ActivityKind.INTERNAL -> Triple("Self-transfer", UpowIcons.Refresh, UpowColors.Info)
        ActivityKind.PENDING -> Triple(item.transferStage().label, UpowIcons.Send, UpowColors.Warn)
    }
    val sign = if (item.netAtomic >= BigInteger.ZERO) "+" else ""
    val amtStr = if (hideBalances) "••••••" else "$sign${formatUpowAtomic(item.netAtomic)} UPOW"
    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick),
        shape = androidx.compose.foundation.shape.RoundedCornerShape(14.dp),
        color = UpowColors.Surface,
        border = androidx.compose.foundation.BorderStroke(1.dp, UpowColors.Line),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(20.dp))
            Spacer(Modifier.width(12.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.titleMedium, color = UpowColors.Text, maxLines = 1)
                Text(
                    text = "${item.transferStage().label}${item.blockHeight?.let { " · #$it" } ?: ""} · ${item.txid.take(12)}…",
                    style = MaterialTheme.typography.bodySmall,
                    color = UpowColors.Subtle,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            Spacer(Modifier.width(8.dp))
            Text(
                text = amtStr,
                style = MaterialTheme.typography.labelLarge.merge(TabularStyle).copy(fontWeight = FontWeight.SemiBold),
                color = if (item.kind == ActivityKind.BURN) UpowColors.Warn else if (item.netAtomic > BigInteger.ZERO) UpowColors.Green else UpowColors.Text,
                maxLines = 2,
                modifier = if (hideBalances) {
                    Modifier.semantics { contentDescription = "Amount hidden" }
                } else {
                    Modifier
                },
            )
        }
    }
}
