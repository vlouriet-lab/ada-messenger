package com.ada.messenger.ui.components

import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import com.ada.messenger.ui.theme.adaColors

enum class ChatPattern {
    SOLID, ROMANCE, GEOMETRY, LIFESTYLE
}

/**
 * Calm, tonal chat canvas. `SOLID` is a pure uncluttered canvas; optional patterns add
 * ultra-delicate architectural micro-texture without competing with message legibility.
 */
@Composable
fun Modifier.chatBackgroundPattern(
    pattern: ChatPattern,
    @Suppress("UNUSED_PARAMETER") isDark: Boolean = MaterialTheme.adaColors.isDark,
): Modifier {
    val ada = MaterialTheme.adaColors
    val baseColor = ada.chatCanvas
    val darkMode = ada.isDark
    val ink = if (darkMode) Color(0xFFBBD0F0) else Color(0xFF284266)
    val accentWash = if (darkMode) Color(0xFF215ED4).copy(alpha = 0.045f) else Color(0xFF215ED4).copy(alpha = 0.03f)

    return this.drawBehind {
        drawRect(baseColor)
        if (pattern == ChatPattern.SOLID) return@drawBehind

        val w = size.width
        val h = size.height

        when (pattern) {
            ChatPattern.LIFESTYLE -> {
                // Architectural micro-dot matrix
                val step = 26.dp.toPx()
                val dotRadius = 1.15.dp.toPx()
                val dotColor = ink.copy(alpha = if (darkMode) 0.055f else 0.065f)
                var y = step * 0.5f
                while (y < h) {
                    var x = step * 0.5f
                    while (x < w) {
                        drawCircle(color = dotColor, radius = dotRadius, center = Offset(x, y))
                        x += step
                    }
                    y += step
                }
            }
            ChatPattern.GEOMETRY -> {
                // Fine architectural blueprint hairline grid
                val step = 44.dp.toPx()
                val stroke = 0.75.dp.toPx()
                val lineColor = ink.copy(alpha = if (darkMode) 0.038f else 0.045f)
                var y = step
                while (y < h) {
                    drawLine(lineColor, Offset(0f, y), Offset(w, y), strokeWidth = stroke)
                    y += step
                }
                var x = step
                while (x < w) {
                    drawLine(lineColor, Offset(x, 0f), Offset(x, h), strokeWidth = stroke)
                    x += step
                }
            }
            ChatPattern.ROMANCE -> {
                // Soft vertical tonal wash + whisper-thin diamond weave
                drawRect(
                    brush = Brush.verticalGradient(
                        colors = listOf(accentWash, Color.Transparent, accentWash.copy(alpha = 0.02f)),
                    ),
                )
                val step = 56.dp.toPx()
                val stroke = 0.75.dp.toPx()
                val lineColor = ink.copy(alpha = if (darkMode) 0.032f else 0.038f)
                val count = ((w + h) / step).toInt() + 2
                for (i in -count..count) {
                    val startX = i * step
                    drawLine(lineColor, Offset(startX, 0f), Offset(startX - h, h), strokeWidth = stroke)
                    drawLine(lineColor, Offset(startX, 0f), Offset(startX + h, h), strokeWidth = stroke)
                }
            }
            ChatPattern.SOLID -> Unit
        }
    }
}
