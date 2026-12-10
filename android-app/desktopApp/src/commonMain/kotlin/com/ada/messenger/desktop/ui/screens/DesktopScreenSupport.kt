package com.ada.messenger.desktop.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import com.ada.messenger.desktop.ui.theme.LocalDesktopColors

@Composable
internal fun SupportStrip(text: String, isError: Boolean = false) {
    val desktopColors = LocalDesktopColors.current
    Surface(
        shape = RoundedCornerShape(12.dp),
        color = if (isError) desktopColors.statusErrorBg else desktopColors.cardSurface,
        border = BorderStroke(
            width = 1.dp,
            color = if (isError) desktopColors.statusErrorDot.copy(alpha = 0.35f) else desktopColors.hairline,
        ),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 9.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Icon(
                imageVector = Icons.Outlined.Info,
                contentDescription = null,
                modifier = Modifier.size(16.dp),
                tint = if (isError) desktopColors.statusErrorDot else MaterialTheme.colorScheme.primary,
            )
            Text(
                text = text,
                style = MaterialTheme.typography.bodySmall,
                color = if (isError) desktopColors.statusErrorFg else MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

internal fun Map<Int, Int>.toPatternBytes(): ByteArray =
    entries
        .sortedBy { it.key }
        .flatMap { listOf(it.key.toByte(), it.value.toByte()) }
        .toByteArray()
