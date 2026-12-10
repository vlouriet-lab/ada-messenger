package com.ada.messenger.ui.components

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.unit.dp
import kotlin.math.PI
import kotlin.math.ceil
import kotlin.math.cos
import kotlin.math.sin
import kotlin.math.sqrt

private data class StaticHexCell(
    val normDist: Float,
    val path: Path,
)

/**
 * Calm, static architectural geometric background intended ONLY for
 * authentication & onboarding screens.
 *
 * Uses a restrained monochrome slate/sapphire hex blueprint fading out
 * from top-center with zero continuous animation (no neon glow, zero GPU churn).
 */
@Composable
fun AdaHexBackground(
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit,
) {
    val colorScheme = MaterialTheme.colorScheme
    val dark = colorScheme.background.luminance() < 0.45f

    val base = colorScheme.background
    val accentGlow = if (dark) Color(0xFF5B9BFF).copy(alpha = 0.065f) else Color(0xFF215ED4).copy(alpha = 0.055f)
    val lineColor = if (dark) Color(0xFF93A8C7) else Color(0xFF335280)
    val maxLineAlpha = if (dark) 0.055f else 0.05f

    Box(
        modifier = modifier
            .fillMaxSize()
            .drawWithCache {
                val cells = buildStaticHexCells(size)
                val focal = Offset(size.width * 0.5f, size.height * 0.16f)
                val topVignette = Brush.radialGradient(
                    colors = listOf(accentGlow, Color.Transparent),
                    center = focal,
                    radius = (size.width.coerceAtLeast(size.height) * 0.65f).coerceAtLeast(1f),
                )
                val stroke = Stroke(width = 0.8.dp.toPx())
                onDrawBehind {
                    drawRect(base)
                    drawRect(topVignette)
                    cells.forEach { cell ->
                        val fade = (1f - cell.normDist)
                        val alpha = (fade * fade * maxLineAlpha).coerceIn(0f, maxLineAlpha)
                        if (alpha > 0.004f) {
                            drawPath(
                                path = cell.path,
                                color = lineColor.copy(alpha = alpha),
                                style = stroke,
                            )
                        }
                    }
                }
            },
        content = content,
    )
}

private fun buildStaticHexCells(size: Size): List<StaticHexCell> {
    if (size.width <= 0f || size.height <= 0f) return emptyList()

    val radius = 112f
    val hexWidth = sqrt(3f) * radius
    val rowStep = radius * 1.5f
    val cols = ceil(size.width / hexWidth).toInt() + 2
    val rows = ceil(size.height / rowStep).toInt() + 2
    val maxDist = (size.width.coerceAtLeast(size.height) * 0.72f).coerceAtLeast(1f)
    val cells = ArrayList<StaticHexCell>(cols * rows)

    for (row in -1 until rows) {
        for (col in -1 until cols) {
            val odd = col % 2 != 0
            val cx = col * hexWidth + if (odd) hexWidth / 2f else 0f
            val cy = row * rowStep + if (odd) rowStep / 2f else 0f
            val dx = cx - size.width * 0.5f
            val dy = cy - size.height * 0.18f
            val dist = sqrt(dx * dx + dy * dy)
            val normDist = (dist / maxDist).coerceIn(0f, 1f)
            if (normDist >= 0.96f) continue

            val path = Path()
            for (point in 0 until 6) {
                val angle = (PI / 180.0 * (60.0 * point - 30.0)).toFloat()
                val x = cx + radius * cos(angle)
                val y = cy + radius * sin(angle)
                if (point == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            path.close()
            cells.add(StaticHexCell(normDist = normDist, path = path))
        }
    }

    return cells
}
