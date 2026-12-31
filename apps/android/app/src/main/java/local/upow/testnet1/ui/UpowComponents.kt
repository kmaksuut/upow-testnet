package local.upow.testnet1.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import local.upow.testnet1.theme.MonoStyle
import local.upow.testnet1.theme.TabularStyle
import local.upow.testnet1.theme.UpowColors

enum class PillTone { ACCENT, GREEN, WARN, NEG, INFO, NEUTRAL }

@Composable
fun toneColors(tone: PillTone): Triple<Color, Color, Color> = when (tone) {
    PillTone.ACCENT -> Triple(UpowColors.AccentSoft, UpowColors.AccentLine, UpowColors.Accent)
    PillTone.GREEN -> Triple(UpowColors.GreenBg, UpowColors.GreenLine, UpowColors.Green)
    PillTone.WARN -> Triple(UpowColors.WarnBg, UpowColors.WarnLine, UpowColors.Warn)
    PillTone.NEG -> Triple(UpowColors.NegBg, UpowColors.NegLine, UpowColors.Neg)
    PillTone.INFO -> Triple(UpowColors.InfoBg, UpowColors.InfoLine, UpowColors.Info)
    PillTone.NEUTRAL -> Triple(UpowColors.Raised, UpowColors.Line, UpowColors.Muted)
}

@Composable
fun UpowCard(
    modifier: Modifier = Modifier,
    containerColor: Color = UpowColors.Surface,
    borderColor: Color = UpowColors.Line,
    content: @Composable ColumnScope.() -> Unit,
) {
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(16.dp),
        color = containerColor,
        border = BorderStroke(1.dp, borderColor),
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
            content = content,
        )
    }
}

@Composable
fun StatusPill(
    text: String,
    tone: PillTone,
    modifier: Modifier = Modifier,
) {
    val (bg, line, fg) = toneColors(tone)
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(999.dp))
            .background(bg)
            .border(1.dp, line, RoundedCornerShape(999.dp))
            .padding(horizontal = 10.dp, vertical = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = text,
            style = MaterialTheme.typography.labelMedium,
            color = fg,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun NoticeBanner(
    tone: PillTone,
    title: String,
    body: String,
    modifier: Modifier = Modifier,
) {
    val (bg, line, fg) = toneColors(tone)
    Surface(
        modifier = modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = bg,
        border = BorderStroke(1.dp, line),
    ) {
        Column(modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp)) {
            Text(text = title, style = MaterialTheme.typography.labelLarge, color = fg)
            if (body.isNotBlank()) {
                Spacer(Modifier.height(3.dp))
                Text(text = body, style = MaterialTheme.typography.bodySmall, color = UpowColors.Text)
            }
        }
    }
}

@Composable
fun SectionHeader(text: String, modifier: Modifier = Modifier) {
    Text(
        text = text.uppercase(),
        style = MaterialTheme.typography.labelMedium,
        color = UpowColors.Subtle,
        modifier = modifier.padding(start = 2.dp, top = 4.dp),
    )
}

@Composable
fun PrimaryActionButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    icon: ImageVector? = null,
    containerColor: Color = UpowColors.Accent,
    contentColor: Color = UpowColors.AccentInk,
) {
    Button(
        onClick = onClick,
        enabled = enabled,
        modifier = modifier.heightIn(min = 48.dp),
        shape = RoundedCornerShape(12.dp),
        colors = ButtonDefaults.buttonColors(
            containerColor = containerColor,
            contentColor = contentColor,
            disabledContainerColor = UpowColors.Raised,
            disabledContentColor = UpowColors.Subtle,
        ),
    ) {
        if (icon != null) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(8.dp))
        }
        Text(text = label, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun SecondaryActionButton(
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    icon: ImageVector? = null,
) {
    OutlinedButton(
        onClick = onClick,
        enabled = enabled,
        modifier = modifier.heightIn(min = 48.dp),
        shape = RoundedCornerShape(12.dp),
        border = BorderStroke(1.dp, if (enabled) UpowColors.LineStrong else UpowColors.Line),
        colors = ButtonDefaults.outlinedButtonColors(
            containerColor = UpowColors.Raised,
            contentColor = UpowColors.Text,
            disabledContainerColor = UpowColors.Surface,
            disabledContentColor = UpowColors.Subtle,
        ),
    ) {
        if (icon != null) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(17.dp))
            Spacer(Modifier.width(6.dp))
        }
        Text(text = label, style = MaterialTheme.typography.labelLarge, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

@Composable
fun KeyValueRow(
    key: String,
    value: String,
    monospace: Boolean = false,
    valueColor: Color = UpowColors.Text,
    maxValueLines: Int = 2,
    valueContentDescription: String? = null,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 3.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = key,
            style = MaterialTheme.typography.bodySmall,
            color = UpowColors.Subtle,
            modifier = Modifier.weight(0.42f),
        )
        Text(
            text = value,
            style = (if (monospace) MonoStyle else MaterialTheme.typography.bodySmall.merge(TabularStyle))
                .copy(fontWeight = FontWeight.Medium),
            color = valueColor,
            maxLines = maxValueLines,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier
                .weight(0.58f)
                .then(
                    if (valueContentDescription != null) {
                        Modifier.semantics { contentDescription = valueContentDescription }
                    } else {
                        Modifier
                    },
                ),
        )
    }
}

@Composable
fun SelectablePillChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val bg = if (selected) UpowColors.Accent else UpowColors.Raised
    val fg = if (selected) UpowColors.AccentInk else UpowColors.Text
    val stroke = if (selected) UpowColors.Accent else UpowColors.LineStrong
    Box(
        modifier = modifier
            .heightIn(min = 40.dp)
            .clip(RoundedCornerShape(10.dp))
            .background(bg)
            .border(1.dp, stroke, RoundedCornerShape(10.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 12.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelMedium,
            color = fg,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
fun MetricBox(
    label: String,
    value: String,
    modifier: Modifier = Modifier,
    valueColor: Color = UpowColors.Text,
) {
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(12.dp),
        color = UpowColors.Raised,
        border = BorderStroke(1.dp, UpowColors.Line),
    ) {
        Column(modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp)) {
            Text(text = label, style = MaterialTheme.typography.labelSmall, color = UpowColors.Subtle, maxLines = 1)
            Spacer(Modifier.height(3.dp))
            Text(
                text = value,
                style = MaterialTheme.typography.titleMedium.merge(TabularStyle),
                color = valueColor,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
