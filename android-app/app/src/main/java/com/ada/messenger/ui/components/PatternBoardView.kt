package com.ada.messenger.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.*
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.ui.theme.adaColors

// ── Constants ─────────────────────────────────────────────────────────────────

const val BOARD_SIZE = 8
const val PATTERN_CUBES = 16
const val BOARD_CELLS = BOARD_SIZE * BOARD_SIZE  // 64
const val PATTERN_COLORS = 5                      // colour indices 0, 1, 2, 3, 4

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
 */
@Composable
fun getPatternColor(colorIndex: Int?): Color {
    val ada = MaterialTheme.adaColors
    if (colorIndex == null || colorIndex !in 0 until PATTERN_COLORS) {
        return MaterialTheme.colorScheme.surfaceVariant
    }
    return if (ada.isDark) PatternMineralDark[colorIndex] else PatternMineralLight[colorIndex]
}

// ── PatternBoardView ──────────────────────────────────────────────────────────

/**
 * An interactive 8×8 grid where the user taps or drags across cells to place up to 16 coloured cubes.
 */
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
    val haptic = LocalHapticFeedback.current
    val ada = MaterialTheme.adaColors

    val shakeOffset by animateFloatAsState(
        targetValue = if (shakeError) 1f else 0f,
        animationSpec = if (shakeError) keyframes {
            durationMillis = 360
            0f   at 0
            -10f at 45
            10f  at 90
            -8f  at 140
            8f   at 190
            -4f  at 250
            4f   at 300
            0f   at 360
        } else tween(durationMillis = 0),
        label = "shake",
    )

    val cellGap = 4.dp
    val density = LocalDensity.current
    val cellPx = with(density) { cellSize.toPx() }
    val spacePx = with(density) { cellGap.toPx() }
    val stridePx = cellPx + spacePx
    var lastPaintedIndex by remember { mutableStateOf<Int?>(null) }

    Column(
        modifier = modifier,
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Surface(
            modifier = Modifier.offset(x = shakeOffset.dp),
            shape = RoundedCornerShape(18.dp),
            color = ada.cardSurface,
            border = BorderStroke(
                width = 1.dp,
                color = if (shakeError) MaterialTheme.colorScheme.error.copy(alpha = 0.7f) else ada.hairline,
            ),
        ) {
            Box(
                modifier = Modifier
                    .padding(10.dp)
                    .then(
                        if (!readOnly) {
                            Modifier.pointerInput(readOnly, activeColor) {
                                detectDragGestures(
                                    onDragStart = { offset ->
                                        val col = (offset.x / stridePx).toInt()
                                        val row = (offset.y / stridePx).toInt()
                                        if (col in 0 until BOARD_SIZE && row in 0 until BOARD_SIZE) {
                                            val idx = row * BOARD_SIZE + col
                                            lastPaintedIndex = idx
                                            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                            onCellTap(idx)
                                        }
                                    },
                                    onDragEnd = { lastPaintedIndex = null },
                                    onDragCancel = { lastPaintedIndex = null },
                                    onDrag = { change, _ ->
                                        change.consume()
                                        val pos = change.position
                                        val col = (pos.x / stridePx).toInt()
                                        val row = (pos.y / stridePx).toInt()
                                        if (col in 0 until BOARD_SIZE && row in 0 until BOARD_SIZE) {
                                            val idx = row * BOARD_SIZE + col
                                            if (idx != lastPaintedIndex) {
                                                lastPaintedIndex = idx
                                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                onCellTap(idx)
                                            }
                                        }
                                    },
                                )
                            }
                        } else Modifier
                    ),
            ) {
                Column(verticalArrangement = Arrangement.spacedBy(cellGap)) {
                    for (row in 0 until BOARD_SIZE) {
                        Row(horizontalArrangement = Arrangement.spacedBy(cellGap)) {
                            for (col in 0 until BOARD_SIZE) {
                                val index = row * BOARD_SIZE + col
                                PatternCell(
                                    index = index,
                                    colorIndex = selectedCells[index],
                                    readOnly = readOnly,
                                    size = cellSize,
                                    onClick = {
                                        if (!readOnly) {
                                            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                            onCellTap(index)
                                        }
                                    },
                                )
                            }
                        }
                    }
                }
            }
        }

        if (showPalette && !readOnly && onColorSelect != null) {
            Spacer(Modifier.height(14.dp))
            PatternColorPalette(
                selectedColor = activeColor,
                onColorSelect = onColorSelect,
            )
        }

        if (showCounter) {
            Spacer(Modifier.height(if (showPalette && onColorSelect != null) 8.dp else 12.dp))
            PatternCounter(selectedCells = selectedCells, target = PATTERN_CUBES)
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
    val ada = MaterialTheme.adaColors
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(99.dp),
        color = ada.cardSurface,
        border = BorderStroke(1.dp, ada.hairline),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(14.dp),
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
                        .size(28.dp)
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
                                .size(7.dp)
                                .clip(CircleShape)
                                .background(Color.White),
                        )
                    }
                }
            }
        }
    }
}

/**
 * Palette-based action:
 * - If cell is empty and count < 16: places activeColor.
 * - If cell already has activeColor: removes it (toggle off in 1 tap).
 * - If cell has another color: recolors to activeColor in 1 tap.
 */
fun applyCellAction(current: Map<Int, Int>, index: Int, activeColor: Int): Map<Int, Int> {
    val existing = current[index]
    return when {
        existing == null && current.size < PATTERN_CUBES -> current + (index to activeColor)
        existing == null -> current
        existing == activeColor -> current - index
        else -> current + (index to activeColor)
    }
}

/**
 * Convenience function for the parent's `onCellTap` handler (legacy cycling).
 */
fun cycleCell(current: Map<Int, Int>, index: Int): Map<Int, Int> {
    val existing = current[index]
    return when {
        existing == null && current.size < PATTERN_CUBES -> current + (index to 0)
        existing == null -> current
        existing < PATTERN_COLORS - 1 -> current + (index to existing + 1)
        else -> current - index
    }
}

// ── Single cell ────────────────────────────────────────────────────────────────

@Composable
private fun PatternCell(
    index: Int,
    colorIndex: Int?,
    readOnly: Boolean,
    size: Dp,
    onClick: () -> Unit,
) {
    val ada = MaterialTheme.adaColors
    val isFilled = colorIndex != null
    val targetBgColor = getPatternColor(colorIndex)
    val emptyFill = if (ada.isDark) Color(0xFF1A222E) else Color(0xFFF0F3F8)
    val targetFill = if (isFilled) targetBgColor else emptyFill
    val targetBorder = if (isFilled) {
        Color.White.copy(alpha = if (ada.isDark) 0.22f else 0.30f)
    } else {
        ada.hairline
    }

    val bgColor by animateColorAsState(
        targetValue = targetFill,
        animationSpec = tween(durationMillis = 140, easing = FastOutSlowInEasing),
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

    val cellShape = RoundedCornerShape(8.dp)

    Box(
        modifier = Modifier
            .size(size)
            .scale(scale)
            .clip(cellShape)
            .background(
                brush = if (isFilled) {
                    Brush.verticalGradient(
                        colors = listOf(
                            bgColor,
                            bgColor.copy(alpha = 0.86f),
                        ),
                    )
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
                    0    -> "Cell $index colour primary"
                    1    -> "Cell $index colour secondary"
                    2    -> "Cell $index colour tertiary"
                    3    -> "Cell $index colour ruby"
                    4    -> "Cell $index colour emerald"
                    else -> "Cell $index"
                }
            },
    )
}

// ── Counter ────────────────────────────────────────────────────────────────────

@Composable
private fun PatternCounter(selectedCells: Map<Int, Int>, target: Int) {
    val count = selectedCells.size
    val done = count == target
    val textColor by animateColorAsState(
        targetValue = if (done) MaterialTheme.colorScheme.primary
        else MaterialTheme.colorScheme.onSurfaceVariant,
        animationSpec = tween(180),
        label = "counterColor",
    )
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(5.dp),
    ) {
        Text(
            text = "$count / $target",
            style = MaterialTheme.typography.labelMedium.copy(
                fontWeight = if (done) FontWeight.SemiBold else FontWeight.Medium,
                letterSpacing = 1.sp,
            ),
            color = textColor,
        )

        if (count > 0) {
            Row(
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                for (colorIdx in 0 until PATTERN_COLORS) {
                    val colorCount = selectedCells.values.count { it == colorIdx }
                    if (colorCount > 0) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(getPatternColor(colorIdx)),
                            )
                            Text(
                                text = "$colorCount",
                                style = MaterialTheme.typography.labelSmall.copy(fontSize = 11.sp),
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }
    }
}
