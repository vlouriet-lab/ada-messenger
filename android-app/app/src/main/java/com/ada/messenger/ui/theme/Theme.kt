package com.ada.messenger.ui.theme

import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.googlefonts.Font
import androidx.compose.ui.text.googlefonts.GoogleFont
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.R

// ── Google Fonts — Inter ─────────────────────────────────────────────────────

private val fontProvider = GoogleFont.Provider(
    providerAuthority = "com.google.android.gms.fonts",
    providerPackage   = "com.google.android.gms",
    certificates      = R.array.com_google_android_gms_fonts_certs,
)

private val interFont = GoogleFont("Inter")

val InterFontFamily = FontFamily(
    Font(googleFont = interFont, fontProvider = fontProvider, weight = FontWeight.Normal),
    Font(googleFont = interFont, fontProvider = fontProvider, weight = FontWeight.Medium),
    Font(googleFont = interFont, fontProvider = fontProvider, weight = FontWeight.SemiBold),
    Font(googleFont = interFont, fontProvider = fontProvider, weight = FontWeight.Bold),
    Font(googleFont = interFont, fontProvider = fontProvider, weight = FontWeight.ExtraBold),
)

// ── Unified Palette: Obsidian Graphite & Deep Sapphire ───────────────────────

private val DarkColorScheme = darkColorScheme(
    primary              = Color(0xFF5B9BFF), // calm luminous sapphire
    onPrimary            = Color(0xFF071A38),
    primaryContainer     = Color(0xFF1A3A6A), // deep sapphire container
    onPrimaryContainer   = Color(0xFFEAF2FF),
    secondary            = Color(0xFF47B5A5), // muted seafoam for verified / online
    onSecondary          = Color(0xFF042B26),
    secondaryContainer   = Color(0xFF133633),
    onSecondaryContainer = Color(0xFFC7F2EB),
    tertiary             = Color(0xFFD9A05B), // warm muted amber
    onTertiary           = Color(0xFF382004),
    tertiaryContainer    = Color(0xFF442E13),
    onTertiaryContainer  = Color(0xFFFBE0BE),
    error                = Color(0xFFF07474),
    onError              = Color(0xFF440C0E),
    errorContainer       = Color(0xFF3B181B),
    onErrorContainer     = Color(0xFFFFD8D8),
    background           = Color(0xFF0E1116), // calm neutral graphite
    onBackground         = Color(0xFFEDF1F7),
    surface              = Color(0xFF141921), // elevated graphite sheet
    onSurface            = Color(0xFFEDF1F7),
    surfaceVariant       = Color(0xFF1C232E), // inset card / field surface
    onSurfaceVariant     = Color(0xFF93A0B4),
    outline              = Color(0xFF505D70),
    outlineVariant       = Color(0xFF26303F), // razor-sharp 1dp hairline
    scrim                = Color(0xFF000000),
    inverseSurface       = Color(0xFFEAF0F7),
    inverseOnSurface     = Color(0xFF141921),
    inversePrimary       = Color(0xFF215ED4),
)

private val LightColorScheme = lightColorScheme(
    primary              = Color(0xFF215ED4), // refined deep sapphire
    onPrimary            = Color(0xFFFFFFFF),
    primaryContainer     = Color(0xFFDCE8FF),
    onPrimaryContainer   = Color(0xFF0A2454),
    secondary            = Color(0xFF157A6E), // calm mineral seafoam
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
    background           = Color(0xFFF6F8FB), // crisp alabaster paper
    onBackground         = Color(0xFF111824),
    surface              = Color(0xFFFFFFFF),
    onSurface            = Color(0xFF111824),
    surfaceVariant       = Color(0xFFECF0F6),
    onSurfaceVariant     = Color(0xFF5A667A),
    outline              = Color(0xFF8A96A8),
    outlineVariant       = Color(0xFFDCE3ED), // crisp 1dp hairline
    scrim                = Color(0xFF000000),
    inverseSurface       = Color(0xFF1E2530),
    inverseOnSurface     = Color(0xFFF4F7FB),
    inversePrimary       = Color(0xFF5B9BFF),
)

// ── Semantic Extended Tokens (shared philosophy with Desktop) ────────────────

@Immutable
data class AdaExtendedColors(
    val isDark: Boolean,
    val chatCanvas: Color,
    val navSurface: Color,
    val cardSurface: Color,
    val hairline: Color,
    val outgoingBubbleBg: Color,
    val outgoingBubbleText: Color,
    val outgoingBubbleMeta: Color,
    val outgoingBubbleReplyBg: Color,
    val incomingBubbleBg: Color,
    val incomingBubbleBorder: Color,
    val incomingBubbleText: Color,
    val incomingBubbleMeta: Color,
    val composerBg: Color,
    val composerBorder: Color,
    val verifiedBadge: Color,
    val onlineDot: Color,
    val statusGoodBg: Color,
    val statusGoodFg: Color,
    val statusWarnBg: Color,
    val statusWarnFg: Color,
    val statusWarnDot: Color,
    val statusErrorBg: Color,
    val statusErrorFg: Color,
    val statusErrorDot: Color,
)

private val DarkExtendedColors = AdaExtendedColors(
    isDark                = true,
    chatCanvas            = Color(0xFF0E1116),
    navSurface            = Color(0xFF12171F),
    cardSurface           = Color(0xFF151B24),
    hairline              = Color(0xFF232C3A),
    outgoingBubbleBg      = Color(0xFF1E437A),
    outgoingBubbleText    = Color(0xFFF1F6FF),
    outgoingBubbleMeta    = Color(0xFFAEC7EC),
    outgoingBubbleReplyBg = Color(0xFF16335E),
    incomingBubbleBg      = Color(0xFF1A212C),
    incomingBubbleBorder  = Color(0xFF273142),
    incomingBubbleText    = Color(0xFFEDF1F7),
    incomingBubbleMeta    = Color(0xFF8D9AB0),
    composerBg            = Color(0xFF161C26),
    composerBorder        = Color(0xFF293447),
    verifiedBadge         = Color(0xFF47B5A5),
    onlineDot             = Color(0xFF47C48B),
    statusGoodBg          = Color(0xFF122620),
    statusGoodFg          = Color(0xFF7FD9B3),
    statusWarnBg          = Color(0xFF261F12),
    statusWarnFg          = Color(0xFFEBC782),
    statusWarnDot         = Color(0xFFE5B35B),
    statusErrorBg         = Color(0xFF2B1517),
    statusErrorFg         = Color(0xFFF5A3A3),
    statusErrorDot        = Color(0xFFF07474),
)

private val LightExtendedColors = AdaExtendedColors(
    isDark                = false,
    chatCanvas            = Color(0xFFF3F6FA),
    navSurface            = Color(0xFFFFFFFF),
    cardSurface           = Color(0xFFFFFFFF),
    hairline              = Color(0xFFE2E8F0),
    outgoingBubbleBg      = Color(0xFF215ED4),
    outgoingBubbleText    = Color(0xFFFFFFFF),
    outgoingBubbleMeta    = Color(0xFFD5E3FF),
    outgoingBubbleReplyBg = Color(0xFF1A4EB3),
    incomingBubbleBg      = Color(0xFFFFFFFF),
    incomingBubbleBorder  = Color(0xFFE1E7F0),
    incomingBubbleText    = Color(0xFF111824),
    incomingBubbleMeta    = Color(0xFF69758A),
    composerBg            = Color(0xFFFFFFFF),
    composerBorder        = Color(0xFFD5DEE9),
    verifiedBadge         = Color(0xFF157A6E),
    onlineDot             = Color(0xFF1F9D63),
    statusGoodBg          = Color(0xFFE8F6F0),
    statusGoodFg          = Color(0xFF116342),
    statusWarnBg          = Color(0xFFFCF3E3),
    statusWarnFg          = Color(0xFF7C4D0C),
    statusWarnDot         = Color(0xFFD48B1F),
    statusErrorBg         = Color(0xFFFDECEC),
    statusErrorFg         = Color(0xFF8C2020),
    statusErrorDot        = Color(0xFFC93636),
)

val LocalAdaColors = staticCompositionLocalOf { DarkExtendedColors }

val MaterialTheme.adaColors: AdaExtendedColors
    @Composable get() = LocalAdaColors.current

// ── Shapes ───────────────────────────────────────────────────────────────────

private val AdaShapes = Shapes(
    extraSmall = RoundedCornerShape(6.dp),
    small      = RoundedCornerShape(10.dp),
    medium     = RoundedCornerShape(14.dp),
    large      = RoundedCornerShape(18.dp),
    extraLarge = RoundedCornerShape(24.dp),
)

// ── Typography — Inter (refined editorial hierarchy) ─────────────────────────

val AdaBrandingStyle = TextStyle(
    fontFamily    = InterFontFamily,
    fontSize      = 20.sp,
    lineHeight    = 24.sp,
    fontWeight    = FontWeight.SemiBold,
    letterSpacing = 0.6.sp,
)

private val AdaTypography = Typography(
    displayLarge   = TextStyle(fontFamily = InterFontFamily, fontSize = 48.sp, lineHeight = 56.sp, fontWeight = FontWeight.Normal, letterSpacing = (-0.5).sp),
    displayMedium  = TextStyle(fontFamily = InterFontFamily, fontSize = 38.sp, lineHeight = 46.sp, fontWeight = FontWeight.Normal, letterSpacing = (-0.3).sp),
    displaySmall   = TextStyle(fontFamily = InterFontFamily, fontSize = 30.sp, lineHeight = 38.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.25).sp),
    headlineLarge  = TextStyle(fontFamily = InterFontFamily, fontSize = 28.sp, lineHeight = 36.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.25).sp),
    headlineMedium = TextStyle(fontFamily = InterFontFamily, fontSize = 24.sp, lineHeight = 30.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.2).sp),
    headlineSmall  = TextStyle(fontFamily = InterFontFamily, fontSize = 20.sp, lineHeight = 26.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.15).sp),
    titleLarge     = TextStyle(fontFamily = InterFontFamily, fontSize = 19.sp, lineHeight = 25.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.15).sp),
    titleMedium    = TextStyle(fontFamily = InterFontFamily, fontSize = 16.sp, lineHeight = 22.sp, fontWeight = FontWeight.SemiBold, letterSpacing = (-0.1).sp),
    titleSmall     = TextStyle(fontFamily = InterFontFamily, fontSize = 14.5.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold, letterSpacing = 0.sp),
    bodyLarge      = TextStyle(fontFamily = InterFontFamily, fontSize = 15.5.sp, lineHeight = 22.5.sp, fontWeight = FontWeight.Normal, letterSpacing = 0.sp),
    bodyMedium     = TextStyle(fontFamily = InterFontFamily, fontSize = 14.sp, lineHeight = 20.sp, fontWeight = FontWeight.Normal, letterSpacing = 0.sp),
    bodySmall      = TextStyle(fontFamily = InterFontFamily, fontSize = 12.5.sp, lineHeight = 17.sp, fontWeight = FontWeight.Normal, letterSpacing = 0.05.sp),
    labelLarge     = TextStyle(fontFamily = InterFontFamily, fontSize = 14.sp, lineHeight = 20.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.sp),
    labelMedium    = TextStyle(fontFamily = InterFontFamily, fontSize = 12.sp, lineHeight = 16.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.15.sp),
    labelSmall     = TextStyle(fontFamily = InterFontFamily, fontSize = 11.sp, lineHeight = 14.sp, fontWeight = FontWeight.Medium, letterSpacing = 0.25.sp, fontFeatureSettings = "tnum"),
)

// ── Theme modes ──────────────────────────────────────────────────────────────

/** Theme preference — stored via SharedPreferences by SettingsScreen. */
enum class ThemeMode { SYSTEM, LIGHT, DARK }

@Composable
fun ADAMessengerTheme(
    themeMode: ThemeMode = ThemeMode.SYSTEM,
    dynamicColor: Boolean = false,
    content: @Composable () -> Unit,
) {
    val useDark = when (themeMode) {
        ThemeMode.SYSTEM -> isSystemInDarkTheme()
        ThemeMode.LIGHT  -> false
        ThemeMode.DARK   -> true
    }

    val colorScheme = when {
        // Dynamic color on Android 12+ (Material You) — opt-in in Settings so brand polish stays intact
        dynamicColor && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> {
            val ctx = LocalContext.current
            if (useDark) dynamicDarkColorScheme(ctx) else dynamicLightColorScheme(ctx)
        }
        useDark -> DarkColorScheme
        else    -> LightColorScheme
    }

    val extendedColors = if (useDark) DarkExtendedColors else LightExtendedColors

    CompositionLocalProvider(LocalAdaColors provides extendedColors) {
        MaterialTheme(
            colorScheme = colorScheme,
            typography  = AdaTypography,
            shapes      = AdaShapes,
            content     = content,
        )
    }
}
