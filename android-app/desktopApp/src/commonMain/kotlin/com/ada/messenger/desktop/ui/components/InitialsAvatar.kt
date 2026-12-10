package com.ada.messenger.desktop.ui.components

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.desktop.ui.theme.LocalDesktopColors

private data class DesktopMineralTone(val top: Color, val bottom: Color)

private val editorialDesktopAvatarTones = listOf(
    DesktopMineralTone(Color(0xFF336CC2), Color(0xFF245299)), // Sapphire
    DesktopMineralTone(Color(0xFF248277), Color(0xFF1A635B)), // Spruce
    DesktopMineralTone(Color(0xFF4D6282), Color(0xFF394B66)), // Slate Blue
    DesktopMineralTone(Color(0xFFB85C49), Color(0xFF944434)), // Terracotta
    DesktopMineralTone(Color(0xFF72508C), Color(0xFF593C70)), // Muted Plum
    DesktopMineralTone(Color(0xFFA87A32), Color(0xFF876022)), // Warm Ochre
    DesktopMineralTone(Color(0xFF2A7996), Color(0xFF1E5D75)), // Deep Ocean
    DesktopMineralTone(Color(0xFF3F7E59), Color(0xFF2E6344)), // Forest Sage
)

fun avatarColorForName(name: String): Color {
    if (name.isBlank()) return editorialDesktopAvatarTones[0].top
    val index = kotlin.math.abs(name.fold(0) { acc, c -> acc * 31 + c.code }) % editorialDesktopAvatarTones.size
    return editorialDesktopAvatarTones[index].top
}

private fun avatarToneForName(name: String): DesktopMineralTone {
    if (name.isBlank()) return editorialDesktopAvatarTones[0]
    val index = kotlin.math.abs(name.fold(0) { acc, c -> acc * 31 + c.code }) % editorialDesktopAvatarTones.size
    return editorialDesktopAvatarTones[index]
}

@Composable
fun InitialsAvatar(
    name: String,
    modifier: Modifier = Modifier,
    size: Dp = 40.dp,
    fontSize: TextUnit = 15.sp,
    isOnline: Boolean? = null,
) {
    val initials = remember(name) {
        val parts = name.trim().split(' ', '_', '-').filter { it.isNotBlank() }
        val letters = parts.mapNotNull { w -> w.firstOrNull { it.isLetter() } }
        when {
            letters.size >= 2 -> "${letters[0].uppercaseChar()}${letters[1].uppercaseChar()}"
            letters.size == 1 -> letters[0].uppercaseChar().toString()
            else -> name.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "?"
        }
    }
    val tone = remember(name) { avatarToneForName(name) }
    val brush = remember(tone) { Brush.verticalGradient(listOf(tone.top, tone.bottom)) }
    val desktopColors = LocalDesktopColors.current

    Box(modifier = modifier.size(size)) {
        Box(
            modifier = Modifier
                .size(size)
                .clip(CircleShape)
                .background(brush),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                text = initials,
                color = Color.White,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = 0.4.sp,
                fontSize = fontSize,
                textAlign = TextAlign.Center,
                maxLines = 1,
            )
        }

        if (isOnline != null) {
            val dotSize = (size.value * 0.25f).coerceIn(9f, 13f).dp
            val borderBg = desktopColors.conversationListBg
            val dotColor = if (isOnline) desktopColors.onlineIndicator else MaterialTheme.colorScheme.outline
            Box(
                modifier = Modifier
                    .size(dotSize + 3.dp)
                    .align(Alignment.BottomEnd)
                    .clip(CircleShape)
                    .background(borderBg),
                contentAlignment = Alignment.Center,
            ) {
                Box(
                    modifier = Modifier
                        .size(dotSize)
                        .clip(CircleShape)
                        .background(dotColor),
                )
            }
        }
    }
}
