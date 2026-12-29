package local.upow.testnet1.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

object UpowColors {
    val Canvas = Color(0xFF0E1013)
    val Bar = Color(0xFF0B0D10)
    val Surface = Color(0xFF14171C)
    val Raised = Color(0xFF1B1F26)
    val RaisedHigh = Color(0xFF232832)
    val Line = Color(0xFF262B34)
    val LineStrong = Color(0xFF353C49)
    val Text = Color(0xFFF2F1ED)
    val Muted = Color(0xFF9AA1AC)
    val Subtle = Color(0xFF7D8592)

    val Accent = Color(0xFFFFB38B)
    val AccentBright = Color(0xFFFFC9AA)
    val AccentInk = Color(0xFF27150D)
    val AccentSoft = Color(0xFF2B1D16)
    val AccentLine = Color(0xFF5E4036)

    val Green = Color(0xFF55C48C)
    val GreenBg = Color(0xFF14241C)
    val GreenLine = Color(0xFF244736)

    val Warn = Color(0xFFE9B95A)
    val WarnBg = Color(0xFF251F12)
    val WarnLine = Color(0xFF4A3C1E)

    val Neg = Color(0xFFE37368)
    val NegBg = Color(0xFF2A1817)
    val NegLine = Color(0xFF542B28)

    val Info = Color(0xFF7DD3FC)
    val InfoBg = Color(0xFF18252E)
    val InfoLine = Color(0xFF2C4859)
}

private val UpowDarkColorScheme = darkColorScheme(
    primary = UpowColors.Accent,
    onPrimary = UpowColors.AccentInk,
    primaryContainer = UpowColors.AccentSoft,
    onPrimaryContainer = UpowColors.AccentBright,
    secondary = UpowColors.Info,
    onSecondary = Color(0xFF062533),
    secondaryContainer = UpowColors.InfoBg,
    onSecondaryContainer = UpowColors.Info,
    tertiary = UpowColors.Green,
    onTertiary = Color(0xFF072818),
    tertiaryContainer = UpowColors.GreenBg,
    onTertiaryContainer = UpowColors.Green,
    background = UpowColors.Canvas,
    onBackground = UpowColors.Text,
    surface = UpowColors.Surface,
    onSurface = UpowColors.Text,
    surfaceVariant = UpowColors.Raised,
    onSurfaceVariant = UpowColors.Muted,
    surfaceContainerLowest = UpowColors.Bar,
    surfaceContainerLow = UpowColors.Canvas,
    surfaceContainer = UpowColors.Surface,
    surfaceContainerHigh = UpowColors.Raised,
    surfaceContainerHighest = UpowColors.RaisedHigh,
    outline = UpowColors.LineStrong,
    outlineVariant = UpowColors.Line,
    error = UpowColors.Neg,
    onError = Color(0xFF330C09),
    errorContainer = UpowColors.NegBg,
    onErrorContainer = UpowColors.Neg,
)

private val UpowTypography = Typography(
    displaySmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Bold,
        fontSize = 30.sp,
        lineHeight = 36.sp,
        letterSpacing = (-0.5).sp,
        fontFeatureSettings = "tnum",
    ),
    headlineSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 22.sp,
        lineHeight = 28.sp,
        fontFeatureSettings = "tnum",
    ),
    titleLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 18.sp,
        lineHeight = 24.sp,
    ),
    titleMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 15.sp,
        lineHeight = 20.sp,
    ),
    bodyLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 15.sp,
        lineHeight = 21.sp,
    ),
    bodyMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 13.5.sp,
        lineHeight = 19.sp,
    ),
    bodySmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Normal,
        fontSize = 12.sp,
        lineHeight = 16.sp,
    ),
    labelLarge = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 13.5.sp,
        lineHeight = 18.sp,
    ),
    labelMedium = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.SemiBold,
        fontSize = 11.5.sp,
        lineHeight = 15.sp,
        letterSpacing = 0.2.sp,
    ),
    labelSmall = TextStyle(
        fontFamily = FontFamily.SansSerif,
        fontWeight = FontWeight.Medium,
        fontSize = 10.5.sp,
        lineHeight = 14.sp,
        letterSpacing = 0.4.sp,
    ),
)

val TabularStyle = TextStyle(fontFeatureSettings = "tnum")
val MonoStyle = TextStyle(fontFamily = FontFamily.Monospace, fontFeatureSettings = "tnum")

@Composable
fun UpowTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = UpowDarkColorScheme,
        typography = UpowTypography,
        content = content,
    )
}
