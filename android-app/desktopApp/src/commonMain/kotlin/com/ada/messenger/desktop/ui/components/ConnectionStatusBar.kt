package com.ada.messenger.desktop.ui.components

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.ada.messenger.desktop.model.DesktopBridgeStatus
import com.ada.messenger.desktop.ui.theme.LocalDesktopColors

private enum class ConnectionLevel { Good, Degraded, Slow, Failed }

private fun routeToLevel(status: DesktopBridgeStatus?): ConnectionLevel {
    if (status == null) return ConnectionLevel.Failed
    return when (status.lastRoute) {
        "iroh_live" -> ConnectionLevel.Good
        "local_mesh",
        "bridge_websocket_tls",
        "bridge_domain_front",
        "bridge_meek",
        "bridge_obfs4" -> ConnectionLevel.Degraded
        "mailbox_bridge",
        "offline_queue" -> ConnectionLevel.Slow
        null -> when {
            status.irohReady -> ConnectionLevel.Good
            status.hasWorking -> ConnectionLevel.Degraded
            else -> ConnectionLevel.Failed
        }
        else -> ConnectionLevel.Failed
    }
}

private fun routeLabel(status: DesktopBridgeStatus?): String {
    val route = status?.lastRoute ?: return when {
        status?.irohReady == true -> "Прямое соединение"
        status?.hasWorking == true -> "Соединение активно"
        else -> "Подключение..."
    }
    return when (route) {
        "iroh_live" -> "Прямое соединение"
        "bridge_websocket_tls" -> "Bridge · WebSocket TLS"
        "bridge_domain_front" -> "Bridge · Domain Front"
        "bridge_meek" -> "Bridge · Meek"
        "bridge_obfs4" -> "Bridge · obfs4"
        "mailbox_bridge" -> "Mailbox (асинхронно)"
        "local_mesh" -> "Локальная сеть"
        "offline_queue" -> "Офлайн — очередь отправки"
        "failed" -> "Нет маршрута"
        else -> route
    }
}

/**
 * Quiet, unobtrusive connection health bar for Desktop.
 * Completely hidden when the connection is healthy (`Good`), and renders a low-saturation
 * hairline-bordered bar when degraded, delayed, or offline.
 */
@Composable
fun ConnectionStatusBar(
    bridgeStatus: DesktopBridgeStatus?,
    modifier: Modifier = Modifier,
) {
    val level = routeToLevel(bridgeStatus)
    val desktopColors = LocalDesktopColors.current
    val showBanner = level != ConnectionLevel.Good

    AnimatedVisibility(
        visible = showBanner,
        enter = expandVertically(animationSpec = tween(220)) + fadeIn(animationSpec = tween(200)),
        exit = shrinkVertically(animationSpec = tween(240)) + fadeOut(animationSpec = tween(200)),
    ) {
        val bgColor by animateColorAsState(
            targetValue = when (level) {
                ConnectionLevel.Failed -> desktopColors.statusErrorBg
                else -> desktopColors.statusWarnBg
            },
            animationSpec = tween(durationMillis = 280),
            label = "statusBg",
        )
        val dotColor by animateColorAsState(
            targetValue = when (level) {
                ConnectionLevel.Failed -> desktopColors.statusErrorDot
                else -> desktopColors.statusWarnDot
            },
            animationSpec = tween(durationMillis = 280),
            label = "statusDot",
        )
        val textColor = when (level) {
            ConnectionLevel.Failed -> desktopColors.statusErrorFg
            else -> desktopColors.statusWarnFg
        }

        Column(modifier = modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(bgColor)
                    .padding(horizontal = 14.dp, vertical = 5.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(dotColor),
                )
                Text(
                    text = routeLabel(bridgeStatus),
                    color = textColor,
                    style = MaterialTheme.typography.labelSmall,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            HorizontalDivider(thickness = 1.dp, color = desktopColors.hairline)
        }
    }
}
