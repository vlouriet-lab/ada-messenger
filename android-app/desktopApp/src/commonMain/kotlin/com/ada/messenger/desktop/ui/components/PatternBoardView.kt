package com.ada.messenger.desktop.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.FastOutSlowInEasing
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.keyframes
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.desktop.ui.theme.LocalDesktopColors

const val BOARD_SIZE = 8
const val PATTERN_CUBES = 16
const val PATTERN_COLORS = 5

private val PatternMineralDark = listOf(
    Color(0xFF5B9BFF), // 0: Luminous Sapphire
    Color(0xFF3EB8A4), // 1: Mineral Seafoam
    Color(0xFFE0A248), // 2: Warm Amber
    Color(0xFFDF6C6C), // 3: Soft Coral
    Color(0xFF917EE8), // 4: Muted Iris
)

private val PatternMineralLight = listOf(
    Color(0xFF2563EB), // 0: Deep Sapphire
    Color(0xFF0F8B79), // 1: Deep Seafoam
    Color(0xFFC9821E), // 2: Burnished Amber
    Color(0xFFCC4C52), // 3: Refined Coral
    Color(0xFF6D5BD0), // 4: Deep Iris
)

/**
 * Returns a harmonious mineral tone for each pattern color index (0 to 4).
 * Matches Android's `PatternBoardView` 1:1.
 */
@Composable
fun getPatternColor(colorIndex: Int?): Color {
    val desktopColors = LocalDesktopColors.current
    if (colorIndex == null || colorIndex !in 0 until PATTERN_COLORS) {
        return MaterialTheme.colorScheme.surfaceVariant
    }
    return if (desktopColors.isDark) PatternMineralDark[colorIndex] else PatternMineralLight[colorIndex]
}

@Composable
fun PatternBoardView(
    selectedCells: Map<Int, Int>,
    onCellTap: (Int) -> Unit,
    modifier: Modifier = Modifier,
    activeColor: Int = 0,
    onColorSelect: ((Int) -> Unit)? = null,
    readOnly: Boolean = false,
    cellSize: Dp = 35.dp,
    showCounter: Boolean = true,
    showPalette: Boolean = true,
    shakeError: Boolean = false,
) {
    val desktopColors = LocalDesktopColors.current
    val shakeOffset by animateFloatAsState(
        targetValue = if (shakeError) 1f else 0f,
        animationSpec = if (shakeError) keyframes {
            durationMillis = 360
            0f at 0
            -10f at 45
            10f at 90
            -8f at 140
            8f at 190
            -4f at 250
            4f at 300
            0f at 360
        } else {
            tween(durationMillis = 0)
        },
        label = "shake",
    )

    Column(
        modifier = modifier,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Surface(
            modifier = Modifier.offset(x = shakeOffset.dp),
            shape = RoundedCornerShape(16.dp),
            color = desktopColors.chatAreaBg,
            border = BorderStroke(
                width = 1.dp,
                color = if (shakeError) MaterialTheme.colorScheme.error.copy(alpha = 0.7f) else desktopColors.hairline,
            ),
        ) {
            Box(modifier = Modifier.padding(10.dp)) {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    for (row in 0 until BOARD_SIZE) {
                        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                            for (col in 0 until BOARD_SIZE) {
                                val index = row * BOARD_SIZE + col
                                PatternCell(
                                    index = index,
                                    colorIndex = selectedCells[index],
                                    readOnly = readOnly,
                                    size = cellSize,
                                    onClick = { if (!readOnly) onCellTap(index) },
                                )
                            }
                        }
                    }
                }
            }
        }

        if (showPalette && !readOnly && onColorSelect != null) {
            Spacer(Modifier.height(12.dp))
            PatternColorPalette(
                selectedColor = activeColor,
                onColorSelect = onColorSelect,
            )
        }

        if (showCounter) {
            Spacer(Modifier.height(if (showPalette && onColorSelect != null) 8.dp else 12.dp))
            PatternCounter(count = selectedCells.size, target = PATTERN_CUBES)
        }
    }
}

/**
 * 5-color mineral palette selector inside a refined capsule dock.
 */
@Composable
fun PatternColorPalette(
    selectedColor: Int,
    onColorSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
) {
    val desktopColors = LocalDesktopColors.current
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(99.dp),
        color = desktopColors.chatAreaBg,
        border = BorderStroke(1.dp, desktopColors.hairline),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            for (i in 0 until PATTERN_COLORS) {
                val color = getPatternColor(i)
                val isSelected = selectedColor == i
                val scale by animateFloatAsState(
                    targetValue = if (isSelected) 1.16f else 1.0f,
                    animationSpec = spring(
                        dampingRatio = Spring.DampingRatioNoBouncy,
                        stiffness = Spring.StiffnessMedium,
                    ),
                    label = "paletteScale-$i",
                )

                Box(
                    modifier = Modifier
                        .size(26.dp)
                        .scale(scale)
                        .clip(CircleShape)
                        .background(color)
                        .border(
                            width = if (isSelected) 2.5.dp else 1.dp,
                            color = if (isSelected) MaterialTheme.colorScheme.onSurface else Color.White.copy(alpha = 0.25f),
                            shape = CircleShape,
                        )
                        .clickable(enabled = enabled) { onColorSelect(i) },
                    contentAlignment = Alignment.Center,
                ) {
                    if (isSelected) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(Color.White),
                        )
                    }
                }
            }
        }
    }
}

fun applyCellAction(current: Map<Int, Int>, index: Int, activeColor: Int): Map<Int, Int> {
    val existing = current[index]
    return when {
        existing == null && current.size < PATTERN_CUBES -> current + (index to activeColor)
        existing == null -> current
        existing == activeColor -> current - index
        else -> current + (index to activeColor)
    }
}

fun cycleCell(current: Map<Int, Int>, index: Int): Map<Int, Int> {
    val existing = current[index]
    return when {
        existing == null && current.size < PATTERN_CUBES -> current + (index to 0)
        existing == null -> current
        existing < PATTERN_COLORS - 1 -> current + (index to existing + 1)
        else -> current - index
    }
}

@Composable
private fun PatternCell(
    index: Int,
    colorIndex: Int?,
    readOnly: Boolean,
    size: Dp,
    onClick: () -> Unit,
) {
    val desktopColors = LocalDesktopColors.current
    val isFilled = colorIndex != null
    val targetBgColor = getPatternColor(colorIndex)
    val emptyFill = if (desktopColors.isDark) Color(0xFF1A222E) else Color(0xFFEDF1F7)
    val targetFill = if (isFilled) targetBgColor else emptyFill
    val targetBorder = if (isFilled) {
        Color.White.copy(alpha = if (desktopColors.isDark) 0.22f else 0.30f)
    } else {
        desktopColors.hairline
    }

    val bgColor by animateColorAsState(
        targetValue = targetFill,
        animationSpec = tween(140, easing = FastOutSlowInEasing),
        label = "cellBg-$index",
    )
    val borderColor by animateColorAsState(
        targetValue = targetBorder,
        animationSpec = tween(140),
        label = "cellBorder-$index",
    )
    val scale by animateFloatAsState(
        targetValue = if (isFilled) 1.0f else 0.94f,
        animationSpec = spring(
            dampingRatio = Spring.DampingRatioMediumBouncy,
            stiffness = Spring.StiffnessMedium,
        ),
        label = "scale-$index",
    )

    val cellShape = RoundedCornerShape(7.dp)

    Box(
        modifier = Modifier
            .size(size)
            .scale(scale)
            .clip(cellShape)
            .background(
                brush = if (isFilled) {
                    Brush.verticalGradient(colors = listOf(bgColor, bgColor.copy(alpha = 0.86f)))
                } else {
                    Brush.verticalGradient(colors = listOf(bgColor, bgColor))
                },
            )
            .border(
                width = if (isFilled) 1.dp else 0.75.dp,
                color = borderColor,
                shape = cellShape,
            )
            .clickable(
                enabled = !readOnly,
                interactionSource = remember { MutableInteractionSource() },
                indication = null,
                onClick = onClick,
            )
            .semantics {
                contentDescription = when (colorIndex) {
                    null -> "Cell $index empty"
                    0 -> "Cell $index colour primary"
                    1 -> "Cell $index colour secondary"
                    2 -> "Cell $index colour tertiary"
                    3 -> "Cell $index colour ruby"
                    4 -> "Cell $index colour emerald"
                    else -> "Cell $index"
                }
            },
    )
}

@Composable
private fun PatternCounter(count: Int, target: Int) {
    val done = count == target
    val textColor by animateColorAsState(
        targetValue = if (done) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant,
        animationSpec = tween(180),
        label = "counterColor",
    )
    Text(
        text = "$count / $target",
        style = MaterialTheme.typography.labelMedium.copy(
            fontWeight = if (done) FontWeight.SemiBold else FontWeight.Medium,
            letterSpacing = 1.sp,
        ),
        color = textColor,
    )
}
