package com.ada.messenger.desktop.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

// ── Unified Palette: Obsidian Graphite & Deep Sapphire (mirrors Android) ─────

private val DarkColorScheme = darkColorScheme(
    primary              = Color(0xFF5B9BFF),
    onPrimary            = Color(0xFF071A38),
    primaryContainer     = Color(0xFF1A3A6A),
    onPrimaryContainer   = Color(0xFFEAF2FF),
    secondary            = Color(0xFF47B5A5),
    onSecondary          = Color(0xFF042B26),
    secondaryContainer   = Color(0xFF133633),
    onSecondaryContainer = Color(0xFFC7F2EB),
    tertiary             = Color(0xFFD9A05B),
    onTertiary           = Color(0xFF382004),
    tertiaryContainer    = Color(0xFF442E13),
    onTertiaryContainer  = Color(0xFFFBE0BE),
    error                = Color(0xFFF07474),
    onError              = Color(0xFF440C0E),
    errorContainer       = Color(0xFF3B181B),
    onErrorContainer     = Color(0xFFFFD8D8),
    background           = Color(0xFF0E1116),
    onBackground         = Color(0xFFEDF1F7),
    surface              = Color(0xFF141921),
    onSurface            = Color(0xFFEDF1F7),
    surfaceVariant       = Color(0xFF1C232E),
    onSurfaceVariant     = Color(0xFF93A0B4),
    outline              = Color(0xFF505D70),
    outlineVariant       = Color(0xFF26303F),
)

private val LightColorScheme = lightColorScheme(
    primary              = Color(0xFF215ED4),
    onPrimary            = Color(0xFFFFFFFF),
    primaryContainer     = Color(0xFFDCE8FF),
    onPrimaryContainer   = Color(0xFF0A2454),
    secondary            = Color(0xFF157A6E),
    onSecondary          = Color(0xFFFFFFFF),
    secondaryContainer   = Color(0xFFD7F1EC),
    onSecondaryContainer = Color(0xFF06322C),
    tertiary             = Color(0xFFB06A1E),
    onTertiary           = Color(0xFFFFFFFF),
    tertiaryContainer    = Color(0xFFFAE6CE),
    onTertiaryContainer  = Color(0xFF3B1F04),
    error                = Color(0xFFC93636),
    onError              = Color(0xFFFFFFFF),
    errorContainer       = Color(0xFFFCE8E8),
    onErrorContainer     = Color(0xFF691111),
    background           = Color(0xFFF6F8FB),
    onBackground         = Color(0xFF111824),
    surface              = Color(0xFFFFFFFF),
    onSurface            = Color(0xFF111824),
    surfaceVariant       = Color(0xFFECF0F6),
    onSurfaceVariant     = Color(0xFF5A667A),
    outline              = Color(0xFF8A96A8),
    outlineVariant       = Color(0xFFDCE3ED),
)

private val AdaDesktopShapes = Shapes(
    extraSmall = RoundedCornerShape(6.dp),
    small      = RoundedCornerShape(10.dp),
    medium     = RoundedCornerShape(14.dp),
    large      = RoundedCornerShape(18.dp),
    extraLarge = RoundedCornerShape(24.dp),
)

private val AdaTypography = Typography(
    displayLarge   = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 44.sp, lineHeight = 52.sp, letterSpacing = (-0.5).sp),
    displayMedium  = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 36.sp, lineHeight = 42.sp, letterSpacing = (-0.3).sp),
    displaySmall   = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 28.sp, lineHeight = 34.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.25).sp),
    headlineLarge  = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 26.sp, lineHeight = 32.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.25).sp),
    headlineMedium = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 21.sp, lineHeight = 27.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.2).sp),
    headlineSmall  = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 18.sp, lineHeight = 24.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.15).sp),
    titleLarge     = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 16.5.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.1).sp),
    titleMedium    = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.05).sp),
    titleSmall     = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 13.5.sp, lineHeight = 18.sp, fontWeight = FontWeight.SemiBold),
    bodyLarge      = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 14.5.sp, lineHeight = 21.sp),
    bodyMedium     = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 13.5.sp, lineHeight = 19.sp),
    bodySmall      = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 12.sp, lineHeight = 16.sp),
    labelLarge     = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 13.sp, lineHeight = 18.sp, fontWeight = FontWeight.Medium),
    labelMedium    = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 11.5.sp, lineHeight = 15.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.15.sp),
    labelSmall     = TextStyle(fontFamily = FontFamily.SansSerif, fontSize = 10.5.sp, lineHeight = 14.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.25.sp, fontFeatureSettings = "tnum"),
)

enum class ThemeMode {
    SYSTEM,
    LIGHT,
    DARK,
}

// ── Desktop Extended Color Tokens (1:1 parity with Android AdaExtendedColors) ─

@Immutable
data class DesktopColorTokens(
    val isDark: Boolean,
    val navRailBg: Color,
    val conversationListBg: Color,
    val chatAreaBg: Color,
    val cardSurface: Color,
    val hairline: Color,
    val myBubbleBg: Color,
    val myBubbleText: Color,
    val myBubbleMeta: Color,
    val theirBubbleBg: Color,
    val theirBubbleBorder: Color,
    val theirBubbleText: Color,
    val theirBubbleMeta: Color,
    val composerBg: Color,
    val composerBorder: Color,
    val onlineIndicator: Color,
    val verifiedBadge: Color,
    val statusWarnBg: Color,
    val statusWarnFg: Color,
    val statusWarnDot: Color,
    val statusErrorBg: Color,
    val statusErrorFg: Color,
    val statusErrorDot: Color,
    val avatarColors: List<Color>,
)

private val editorialAvatarPalette = listOf(
    Color(0xFF336CC2), // Sapphire
    Color(0xFF248277), // Spruce
    Color(0xFF4D6282), // Slate Blue
    Color(0xFFB85C49), // Terracotta
    Color(0xFF72508C), // Muted Plum
    Color(0xFFA87A32), // Warm Ochre
    Color(0xFF2A7996), // Deep Ocean
    Color(0xFF3F7E59), // Forest Sage
)

private val darkDesktopColors = DesktopColorTokens(
    isDark             = true,
    navRailBg          = Color(0xFF0B0E13),
    conversationListBg = Color(0xFF11161E),
    chatAreaBg         = Color(0xFF0E1116),
    cardSurface        = Color(0xFF151B24),
    hairline           = Color(0xFF232C3A),
    myBubbleBg         = Color(0xFF1E437A),
    myBubbleText       = Color(0xFFF1F6FF),
    myBubbleMeta       = Color(0xFFAEC7EC),
    theirBubbleBg      = Color(0xFF1A212C),
    theirBubbleBorder  = Color(0xFF273142),
    theirBubbleText    = Color(0xFFEDF1F7),
    theirBubbleMeta    = Color(0xFF8D9AB0),
    composerBg         = Color(0xFF161C26),
    composerBorder     = Color(0xFF293447),
    onlineIndicator    = Color(0xFF47C48B),
    verifiedBadge      = Color(0xFF47B5A5),
    statusWarnBg       = Color(0xFF261F12),
    statusWarnFg       = Color(0xFFEBC782),
    statusWarnDot      = Color(0xFFE5B35B),
    statusErrorBg      = Color(0xFF2B1517),
    statusErrorFg      = Color(0xFFF5A3A3),
    statusErrorDot     = Color(0xFFF07474),
    avatarColors       = editorialAvatarPalette,
)

private val lightDesktopColors = DesktopColorTokens(
    isDark             = false,
    navRailBg          = Color(0xFFEDF1F7),
    conversationListBg = Color(0xFFF7F9FC),
    chatAreaBg         = Color(0xFFF3F6FA),
    cardSurface        = Color(0xFFFFFFFF),
    hairline           = Color(0xFFE1E7F0),
    myBubbleBg         = Color(0xFF215ED4),
    myBubbleText       = Color(0xFFFFFFFF),
    myBubbleMeta       = Color(0xFFD5E3FF),
    theirBubbleBg      = Color(0xFFFFFFFF),
    theirBubbleBorder  = Color(0xFFE1E7F0),
    theirBubbleText    = Color(0xFF111824),
    theirBubbleMeta    = Color(0xFF69758A),
    composerBg         = Color(0xFFFFFFFF),
    composerBorder     = Color(0xFFD5DEE9),
    onlineIndicator    = Color(0xFF1F9D63),
    verifiedBadge      = Color(0xFF157A6E),
    statusWarnBg       = Color(0xFFFCF3E3),
    statusWarnFg       = Color(0xFF7C4D0C),
    statusWarnDot      = Color(0xFFD48B1F),
    statusErrorBg      = Color(0xFFFDECEC),
    statusErrorFg      = Color(0xFF8C2020),
    statusErrorDot     = Color(0xFFC93636),
    avatarColors       = editorialAvatarPalette,
)

val LocalDesktopColors = staticCompositionLocalOf { darkDesktopColors }

@Composable
fun ADAMessengerDesktopTheme(
    themeMode: ThemeMode = ThemeMode.SYSTEM,
    content: @Composable () -> Unit,
) {
    val useDark = when (themeMode) {
        ThemeMode.SYSTEM -> isSystemInDarkTheme()
        ThemeMode.LIGHT -> false
        ThemeMode.DARK -> true
    }

    CompositionLocalProvider(LocalDesktopColors provides if (useDark) darkDesktopColors else lightDesktopColors) {
        MaterialTheme(
            colorScheme = if (useDark) DarkColorScheme else LightColorScheme,
            typography = AdaTypography,
            shapes = AdaDesktopShapes,
            content = content,
        )
    }
}
