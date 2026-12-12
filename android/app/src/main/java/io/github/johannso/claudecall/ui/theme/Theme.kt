package io.github.johannso.claudecall.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp

// Warm terracotta on paper; deliberately not dynamic color so the app keeps its own face.
private val Light = lightColorScheme(
    primary = Color(0xFFB4532F),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFFFDBCF),
    onPrimaryContainer = Color(0xFF3A0B00),
    secondary = Color(0xFF6F5B4E),
    onSecondary = Color.White,
    secondaryContainer = Color(0xFFF6E3D6),
    onSecondaryContainer = Color(0xFF271810),
    tertiary = Color(0xFF3C6845),
    tertiaryContainer = Color(0xFFBEF0C2),
    onTertiaryContainer = Color(0xFF00210B),
    background = Color(0xFFFAF7F2),
    onBackground = Color(0xFF1F1B17),
    surface = Color(0xFFFAF7F2),
    onSurface = Color(0xFF1F1B17),
    surfaceVariant = Color(0xFFF0E8E0),
    onSurfaceVariant = Color(0xFF52463F),
    surfaceContainerLowest = Color.White,
    surfaceContainerLow = Color(0xFFF6F1EA),
    surfaceContainer = Color(0xFFF1EBE3),
    surfaceContainerHigh = Color(0xFFEBE4DC),
    surfaceContainerHighest = Color(0xFFE5DED6),
    outline = Color(0xFF85746B),
    outlineVariant = Color(0xFFD8C8BE),
    error = Color(0xFFBA1A1A),
    errorContainer = Color(0xFFFFDAD6),
    onErrorContainer = Color(0xFF410002),
)

private val Dark = darkColorScheme(
    primary = Color(0xFFFFB59B),
    onPrimary = Color(0xFF5C1A00),
    primaryContainer = Color(0xFF8A3A1A),
    onPrimaryContainer = Color(0xFFFFDBCF),
    secondary = Color(0xFFDDC1B2),
    onSecondary = Color(0xFF3E2C22),
    secondaryContainer = Color(0xFF564337),
    onSecondaryContainer = Color(0xFFF6E3D6),
    tertiary = Color(0xFFA3D4A7),
    tertiaryContainer = Color(0xFF245030),
    onTertiaryContainer = Color(0xFFBEF0C2),
    background = Color(0xFF1C1A17),
    onBackground = Color(0xFFEDE0D9),
    surface = Color(0xFF1C1A17),
    onSurface = Color(0xFFEDE0D9),
    surfaceVariant = Color(0xFF52463F),
    onSurfaceVariant = Color(0xFFD8C8BE),
    surfaceContainerLowest = Color(0xFF161412),
    surfaceContainerLow = Color(0xFF221F1C),
    surfaceContainer = Color(0xFF282420),
    surfaceContainerHigh = Color(0xFF322E2A),
    surfaceContainerHighest = Color(0xFF3D3934),
    outline = Color(0xFFA08D84),
    outlineVariant = Color(0xFF52463F),
)

private val Type = Typography().let { t ->
    t.copy(
        headlineMedium = t.headlineMedium.copy(fontWeight = FontWeight.SemiBold, letterSpacing = (-0.25).sp),
        titleLarge = t.titleLarge.copy(fontWeight = FontWeight.SemiBold),
        titleMedium = t.titleMedium.copy(fontWeight = FontWeight.SemiBold),
        labelLarge = t.labelLarge.copy(fontWeight = FontWeight.SemiBold),
    )
}

/** Colors of the call screens: always dark, like a phone's in-call UI. */
object CallColors {
    val background = Color(0xFF181512)
    val backgroundTop = Color(0xFF2A211B)
    val onBackground = Color(0xFFF5ECE6)
    val muted = Color(0xFFB8AAA0)
    val accent = Color(0xFFFFB59B)
    val answer = Color(0xFF2E9E57)
    val decline = Color(0xFFD9412F)
    val control = Color(0x29FFFFFF)
    val controlActive = Color(0xFFF5ECE6)
    val bubbleUser = Color(0xFF3B2F27)
    val bubbleClaude = Color(0x14FFFFFF)
}

val Mono = TextStyle(fontFeatureSettings = "tnum")

@Composable
fun ClaudeCallTheme(dark: Boolean = isSystemInDarkTheme(), content: @Composable () -> Unit) {
    MaterialTheme(colorScheme = if (dark) Dark else Light, typography = Type, content = content)
}
