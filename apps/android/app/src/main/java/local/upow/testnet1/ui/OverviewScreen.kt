package local.upow.testnet1.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import local.upow.testnet1.BuildConfig
import local.upow.testnet1.data.ActivityItem
import local.upow.testnet1.data.ActivityKind
import local.upow.testnet1.data.MinerUiState
import local.upow.testnet1.data.formatUpowAtomic
import local.upow.testnet1.theme.TabularStyle
import local.upow.testnet1.theme.UpowColors
import local.upow.testnet1.theme.UpowIcons
import java.math.BigInteger
import java.util.Locale

@Composable
fun OverviewScreen(
    ui: AppUiState,
    miner: MinerUiState,
    onToggleHideBalances: () -> Unit,
    onRefresh: () -> Unit,
    onGoSend: () -> Unit,
    onGoReceive: () -> Unit,
    onGoMiner: () -> Unit,
    onGoActivity: () -> Unit,
    onGoWallet: () -> Unit,
    onOpenReceipt: (ActivityItem) -> Unit,
    modifier: Modifier = Modifier,
) {
    var expandBreakdown by remember { mutableStateOf(false) }
    val scroll = rememberScrollState()
    val acct = ui.activeAccount

    Column(
        modifier = modifier
            .verticalScroll(scroll)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        NoticeBanner(
            tone = PillTone.ACCENT,
            title = "Testnet · UPOW-TESTNET-2",
            body = "Experimental test units have no monetary value. Mainnet has not launched.",
        )

        if (acct == null) {
            UpowCard(containerColor = UpowColors.AccentSoft, borderColor = UpowColors.AccentLine) {
                Text("Welcome to U-PoW", style = MaterialTheme.typography.titleLarge, color = UpowColors.Text)
                Text(
                    "Create an encrypted post-quantum ML-DSA-44 wallet on this device or add a watch-only ut21 address to track balances.",
                    style = MaterialTheme.typography.bodyMedium,
                    color = UpowColors.Muted,
                )
                Spacer(Modifier.height(4.dp))
                PrimaryActionButton(
                    label = "Set up wallet",
                    icon = UpowIcons.Wallet,
                    onClick = onGoWallet,
                    modifier = Modifier.fillMaxWidth(),
                )
            }
        } else {
            // Hero balance card
            UpowCard(containerColor = UpowColors.Surface, borderColor = UpowColors.LineStrong) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(
                                text = acct.label,
                                style = MaterialTheme.typography.titleMedium,
                                color = UpowColors.Text,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                            StatusPill(
                                text = if (acct.isWatchOnly) "Watch-only" else "ML-DSA-44",
                                tone = if (acct.isWatchOnly) PillTone.INFO else PillTone.GREEN,
                            )
                        }
                        Text(
                            text = if (acct.address.length > 26) "${acct.address.take(14)}…${acct.address.takeLast(8)}" else acct.address,
                            style = MaterialTheme.typography.bodySmall,
                            color = UpowColors.Subtle,
                        )
                    }
                    Row {
                        IconButton(onClick = onToggleHideBalances) {
                            Icon(
                                imageVector = if (ui.hideBalances) UpowIcons.Eye else UpowIcons.EyeOff,
                                contentDescription = if (ui.hideBalances) "Show balance" else "Hide balance",
                                tint = UpowColors.Muted,
                            )
                        }
                        IconButton(onClick = onRefresh) {
                            Icon(
                                imageVector = UpowIcons.Refresh,
                                contentDescription = "Refresh balance",
                                tint = UpowColors.Muted,
                            )
                        }
                    }
                }

                Spacer(Modifier.height(2.dp))
                Text("Available balance", style = MaterialTheme.typography.bodySmall, color = UpowColors.Muted)
                val balanceText = when {
                    ui.hideBalances -> "•••••• UPOW"
                    !ui.balance.isLoaded && ui.balance.error != null -> "Unavailable"
                    !ui.balance.isLoaded -> "Loading…"
                    else -> "${formatUpowAtomic(ui.balance.availableAtomic)} UPOW"
                }
                Text(
                    text = balanceText,
                    style = MaterialTheme.typography.displaySmall,
                    color = UpowColors.Text,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    modifier = if (ui.hideBalances) {
                        Modifier.semantics { contentDescription = "Balance hidden" }
                    } else {
                        Modifier
                    },
                )

                val readiness = ui.spendReadiness
                if (ui.journalError != null) {
                    Text(
                        text = ui.journalError,
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Neg,
                    )
                } else if (ui.balance.error != null) {
                    Text(
                        text = ui.balance.error,
                        style = MaterialTheme.typography.bodySmall,
                        color = UpowColors.Warn,
                    )
                } else if (ui.balance.isLoaded) {
                    val freshnessLabel = if (ui.balance.isStale) "Dated / read-only" else "Fresh · gateway (unverified locally)"
                    Text(
                        text = "Tip #${ui.balance.tipHeight} · $freshnessLabel",
                        style = MaterialTheme.typography.labelSmall,
                        color = if (ui.balance.isStale) UpowColors.Warn else UpowColors.Subtle,
                    )
                }

                Spacer(Modifier.height(6.dp))
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    PrimaryActionButton(
                        label = "Send",
                        icon = UpowIcons.Send,
                        enabled = readiness.ready,
                        onClick = onGoSend,
                        modifier = Modifier.weight(1f),
                    )
                    SecondaryActionButton(
                        label = "Receive",
                        icon = UpowIcons.Receive,
                        onClick = onGoReceive,
                        modifier = Modifier.weight(1f),
                    )
                }

                // Expandable balance composition
                HorizontalDivider(color = UpowColors.Line, modifier = Modifier.padding(top = 6.dp))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable { expandBreakdown = !expandBreakdown }
                        .padding(vertical = 4.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("Balance composition", style = MaterialTheme.typography.labelLarge, color = UpowColors.Muted)
                    Icon(UpowIcons.ExpandMore, contentDescription = null, tint = UpowColors.Muted, modifier = Modifier.size(18.dp))
                }
                AnimatedVisibility(visible = expandBreakdown) {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        val mask = { v: BigInteger -> if (ui.hideBalances) "••••••" else "${formatUpowAtomic(v)} UPOW" }
                        val maskDesc = if (ui.hideBalances) "Balance hidden" else null
                        KeyValueRow("Available", mask(ui.balance.availableAtomic), valueColor = UpowColors.Green, valueContentDescription = maskDesc)
                        KeyValueRow("Immature coinbase", mask(ui.balance.immatureAtomic), valueContentDescription = maskDesc)
                        KeyValueRow("Pending locked", mask(ui.balance.lockedAtomic), valueContentDescription = maskDesc)
                        KeyValueRow("Total", mask(ui.balance.totalAtomic), valueContentDescription = maskDesc)
                        KeyValueRow("Source", if (ui.balance.sourceNodeId.isBlank()) "—" else "${ui.balance.sourceNodeId} (${ui.balance.sourceRole})")
                        KeyValueRow("Updated", ui.balance.fetchedAtUtc.ifBlank { "—" })
                    }
                }
            }
        }

        // Compact network & miner status card
        UpowCard {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Network & Miner", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                StatusPill(
                    text = if (miner.isRunning) "Mining · ${miner.stateLabel}" else "Miner idle",
                    tone = if (miner.isRunning) PillTone.GREEN else PillTone.NEUTRAL,
                )
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                MetricBox(
                    label = "Block height",
                    value = if (ui.balance.tipHeight >= 0) "#${ui.balance.tipHeight}" else "—",
                    modifier = Modifier.weight(1f),
                )
                MetricBox(
                    label = "Session H/s",
                    value = String.format(Locale.US, "%.2f", miner.sessionHps),
                    valueColor = if (miner.isRunning) UpowColors.Green else UpowColors.Text,
                    modifier = Modifier.weight(1f),
                )
            }
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = "CPU ${miner.dutyPct}% · ${if (miner.safety.batteryPct >= 0) "${miner.safety.batteryPct}%" else "Battery unavailable"} · ${if (miner.safety.tempCelsius > 0f) String.format(Locale.US, "%.1f°C", miner.safety.tempCelsius) else "Temp unavailable"}",
                    style = MaterialTheme.typography.bodySmall.merge(TabularStyle),
                    color = UpowColors.Muted,
                )
                if (BuildConfig.MINING_ENABLED) {
                    TextButton(onClick = onGoMiner) {
                        Text(if (miner.isRunning) "Manage" else "Open miner", color = UpowColors.Accent)
                    }
                } else {
                    Text("Disabled in Play", style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle)
                }
            }
        }

        // Recent activity card
        UpowCard {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Recent activity", style = MaterialTheme.typography.titleMedium, color = UpowColors.Text)
                TextButton(onClick = onGoActivity) {
                    Text("View all", color = UpowColors.Accent)
                }
            }
            if (ui.activity.isEmpty()) {
                Text(
                    text = if (ui.historyLoading) "Loading recent transactions…" else "No transactions yet for this account.",
                    style = MaterialTheme.typography.bodySmall,
                    color = UpowColors.Muted,
                    modifier = Modifier.padding(vertical = 8.dp),
                )
            } else {
                ui.activity.take(5).forEachIndexed { idx, item ->
                    if (idx > 0) HorizontalDivider(color = UpowColors.Line)
                    CompactActivityRow(item = item, hideBalances = ui.hideBalances, onClick = { onOpenReceipt(item) })
                }
            }
        }
        Spacer(Modifier.height(12.dp))
    }
}

@Composable
fun CompactActivityRow(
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
        ActivityKind.PENDING -> Triple("Outgoing pending", UpowIcons.Send, UpowColors.Warn)
    }
    val sign = if (item.netAtomic >= BigInteger.ZERO) "+" else ""
    val amtStr = if (hideBalances) "••••" else "$sign${formatUpowAtomic(item.netAtomic)} UPOW"
    val amtColor = when {
        item.kind == ActivityKind.BURN -> UpowColors.Warn
        item.netAtomic > BigInteger.ZERO -> UpowColors.Green
        else -> UpowColors.Text
    }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(onClick = onClick)
            .padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(20.dp))
        Spacer(Modifier.width(12.dp))
        Column(modifier = Modifier.weight(1f)) {
            Text(text = title, style = MaterialTheme.typography.titleMedium, color = UpowColors.Text, maxLines = 1)
            Text(
                text = "${item.status}${item.blockHeight?.let { " · #$it" } ?: ""} · ${item.txid.take(10)}…",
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
            color = amtColor,
            maxLines = 2,
            modifier = if (hideBalances) {
                Modifier.semantics { contentDescription = "Amount hidden" }
            } else {
                Modifier
            },
        )
    }
}
