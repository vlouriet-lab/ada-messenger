package com.ada.messenger.ui.components

import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Groups
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.ui.theme.adaColors
import kotlin.math.abs

// ── Curated Editorial Mineral Avatar Palette (shared with Desktop) ───────────

private data class MineralTone(val top: Color, val bottom: Color)

private val EDITORIAL_AVATAR_TONES = listOf(
    MineralTone(Color(0xFF336CC2), Color(0xFF245299)), // Sapphire
    MineralTone(Color(0xFF248277), Color(0xFF1A635B)), // Spruce
    MineralTone(Color(0xFF4D6282), Color(0xFF394B66)), // Slate Blue
    MineralTone(Color(0xFFB85C49), Color(0xFF944434)), // Terracotta
    MineralTone(Color(0xFF72508C), Color(0xFF593C70)), // Muted Plum
    MineralTone(Color(0xFFA87A32), Color(0xFF876022)), // Warm Ochre
    MineralTone(Color(0xFF2A7996), Color(0xFF1E5D75)), // Deep Ocean
    MineralTone(Color(0xFF3F7E59), Color(0xFF2E6344)), // Forest Sage
)

private fun mineralToneFor(seed: String): MineralTone {
    val hash = seed.fold(0) { acc, c -> acc * 31 + c.code }
    return EDITORIAL_AVATAR_TONES[Math.floorMod(hash, EDITORIAL_AVATAR_TONES.size)]
}

internal data class AvatarDef(val emoji: String, val bg: Color)

private val PEER_AVATARS = listOf(
    AvatarDef("🐱", Color(0xFF336CC2)),
    AvatarDef("😺", Color(0xFF248277)),
    AvatarDef("😸", Color(0xFF4D6282)),
    AvatarDef("🐶", Color(0xFFA87A32)),
    AvatarDef("🐕", Color(0xFFB85C49)),
    AvatarDef("🤖", Color(0xFF2A7996)),
    AvatarDef("👾", Color(0xFF72508C)),
    AvatarDef("🐠", Color(0xFF248277)),
    AvatarDef("🐡", Color(0xFF3F7E59)),
    AvatarDef("🐟", Color(0xFF2A7996)),
    AvatarDef("🐰", Color(0xFF72508C)),
    AvatarDef("🦊", Color(0xFFB85C49)),
    AvatarDef("🐻", Color(0xFFA87A32)),
    AvatarDef("🐼", Color(0xFF4D6282)),
    AvatarDef("🐸", Color(0xFF3F7E59)),
    AvatarDef("🐯", Color(0xFFA87A32)),
    AvatarDef("🐙", Color(0xFF72508C)),
    AvatarDef("🦋", Color(0xFF336CC2)),
    AvatarDef("🦎", Color(0xFF3F7E59)),
    AvatarDef("🐧", Color(0xFF4D6282)),
)

internal fun avatarByIndex(index: Int): AvatarDef = PEER_AVATARS[index.coerceIn(0, PEER_AVATARS.size - 1)]

private fun avatarFor(seed: String): AvatarDef {
    val hash = seed.fold(0) { acc, c -> acc * 31 + c.code }
    return PEER_AVATARS[Math.floorMod(hash, PEER_AVATARS.size)]
}

/**
 * Computes up to 2 uppercase initials from a display name, or a deterministic
 * 2-letter monogram from the peer ID for unnamed peers.
 */
fun peerInitialsFor(displayName: String?, peerId: String): String {
    val clean = displayName?.trim().orEmpty()
    val words = clean.split(' ', '_', '-').filter { it.isNotBlank() }
    val letters = words.mapNotNull { word -> word.firstOrNull { it.isLetter() } }
    if (letters.isNotEmpty() && !clean.startsWith("ada://") && clean.length < 40) {
        return letters.take(2).joinToString("").uppercase()
    }
    val h = abs(peerId.fold(0) { acc, c -> acc * 31 + c.code })
    val c1 = ('A'.code + (h % 26)).toChar()
    val c2 = ('A'.code + ((h / 26) % 26)).toChar()
    return "$c1$c2"
}

/**
 * Refined peer avatar with muted editorial mineral tones and clean monogram initials.
 */
@Composable
fun PeerAvatar(
    peerId: String,
    modifier: Modifier = Modifier,
    displayName: String? = null,
    size: Dp = 44.dp,
    isOnline: Boolean? = null,
    useInitials: Boolean = true,
) {
    val av = avatarFor(peerId)
    val initials = remember(displayName, peerId) { peerInitialsFor(displayName, peerId) }
    val tone = remember(peerId) { mineralToneFor(peerId) }
    val brush = remember(tone) { Brush.verticalGradient(listOf(tone.top, tone.bottom)) }
    val displayText = if (useInitials) initials else av.emoji
    val adaColors = MaterialTheme.adaColors

    if (isOnline != null) {
        Box(modifier = modifier) {
            AvatarCircle(
                text = displayText,
                bg = tone.top,
                size = size,
                brush = brush,
                isInitials = useInitials,
            )
            val dotSize = (size.value * 0.25f).coerceIn(10f, 14f).dp
            Surface(
                shape = CircleShape,
                color = if (isOnline) adaColors.onlineDot else MaterialTheme.colorScheme.outline,
                modifier = Modifier
                    .size(dotSize)
                    .align(Alignment.BottomEnd),
                border = BorderStroke(2.dp, MaterialTheme.colorScheme.background),
            ) {}
        }
    } else {
        AvatarCircle(
            text = displayText,
            bg = tone.top,
            size = size,
            brush = brush,
            modifier = modifier,
            isInitials = useInitials,
        )
    }
}

/** Refined group avatar using crisp monochrome vector iconography on a sapphire-slate surface. */
@Composable
fun GroupAvatar(
    modifier: Modifier = Modifier,
    size: Dp = 44.dp,
) {
    val brush = Brush.verticalGradient(
        listOf(Color(0xFF2C5CA8), Color(0xFF1E4178)),
    )
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size)
            .clip(CircleShape)
            .background(brush),
    ) {
        Icon(
            imageVector = Icons.Rounded.Groups,
            contentDescription = null,
            tint = Color(0xFFEAF2FF),
            modifier = Modifier.size((size.value * 0.52f).dp),
        )
    }
}

/** Own user avatar chosen in settings. */
@Composable
fun OwnAvatar(
    index: Int,
    modifier: Modifier = Modifier,
    size: Dp = 44.dp,
) {
    val av = avatarByIndex(index)
    val tone = EDITORIAL_AVATAR_TONES[index.coerceAtLeast(0) % EDITORIAL_AVATAR_TONES.size]
    AvatarCircle(
        text = av.emoji,
        bg = tone.top,
        size = size,
        brush = Brush.verticalGradient(listOf(tone.top, tone.bottom)),
        modifier = modifier,
    )
}

/** Refined avatar picker dialog. */
@Composable
fun AvatarPickerDialog(
    currentIndex: Int,
    onSelect: (Int) -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Выберите аватарку", style = MaterialTheme.typography.titleMedium) },
        text = {
            LazyVerticalGrid(
                columns = GridCells.Fixed(5),
                contentPadding = PaddingValues(4.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                itemsIndexed(PEER_AVATARS) { index, av ->
                    val isSelected = index == currentIndex
                    val scale by animateFloatAsState(
                        targetValue = if (isSelected) 1.08f else 1f,
                        animationSpec = tween(200),
                        label = "avatarScale",
                    )
                    val borderWidth by animateDpAsState(
                        targetValue = if (isSelected) 2.5.dp else 0.dp,
                        animationSpec = tween(200),
                        label = "avatarBorder",
                    )
                    val tone = EDITORIAL_AVATAR_TONES[index % EDITORIAL_AVATAR_TONES.size]
                    Surface(
                        shape = CircleShape,
                        color = Color.Transparent,
                        border = if (isSelected) BorderStroke(borderWidth, MaterialTheme.colorScheme.primary) else null,
                        modifier = Modifier
                            .size(50.dp)
                            .scale(scale)
                            .clip(CircleShape)
                            .background(Brush.verticalGradient(listOf(tone.top, tone.bottom)))
                            .clickable { onSelect(index) },
                    ) {
                        Box(contentAlignment = Alignment.Center) {
                            Text(text = av.emoji, fontSize = 24.sp)
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) { Text("Закрыть") }
        },
    )
}

@Composable
private fun AvatarCircle(
    text: String,
    bg: Color,
    size: Dp,
    modifier: Modifier = Modifier,
    brush: Brush? = null,
    isInitials: Boolean = false,
) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = modifier
            .size(size)
            .clip(CircleShape)
            .then(
                if (brush != null) Modifier.background(brush)
                else Modifier.background(bg)
            ),
    ) {
        Text(
            text = text,
            fontSize = if (isInitials) (size.value * 0.37f).sp else (size.value * 0.50f).sp,
            fontWeight = if (isInitials) FontWeight.SemiBold else FontWeight.Normal,
            letterSpacing = if (isInitials) 0.4.sp else 0.sp,
            color = Color.White,
            maxLines = 1,
        )
    }
}
