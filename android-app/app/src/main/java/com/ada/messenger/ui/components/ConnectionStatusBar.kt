package com.ada.messenger.ui.components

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
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.ada.messenger.R
import com.ada.messenger.core.AdaCoreViewModel.ConnectionLevel
import com.ada.messenger.core.TransportOutcomeSummary
import com.ada.messenger.ui.theme.adaColors
import kotlinx.coroutines.delay

/**
 * Maps internal transport route identifiers to user-facing string resources.
 * Kept internal for unit testing (`ConnectionStatusBarTest`).
 */
internal fun connectionRouteLabelRes(route: String?): Int? = when (route) {
    "iroh_live" -> R.string.conn_route_iroh_live
    "bridge_websocket_tls",
    "bridge_domain_front",
    "bridge_meek",
    "bridge_obfs4" -> R.string.conn_route_bridge
    "local_mesh" -> R.string.conn_route_local_mesh
    "mailbox_bridge" -> R.string.conn_route_mailbox
    "offline_queue" -> R.string.conn_route_offline_queue
    "relay_only_deferred" -> R.string.conn_route_relay_only_deferred
    "failed" -> R.string.conn_route_failed
    else -> null
}

/**
 * Quiet, low-saturation connection health strip that stays completely out of the way
 * when healthy (`GREEN`) and gently notifies when transport degrades or disconnects.
 */
@Composable
fun ConnectionStatusBar(
    level: ConnectionLevel,
    modifier: Modifier = Modifier,
    lastOutcome: TransportOutcomeSummary? = null,
    autoHideWhenGreen: Boolean = true,
) {
    var isVisible by remember { mutableStateOf(level != ConnectionLevel.GREEN) }

    LaunchedEffect(level, lastOutcome, autoHideWhenGreen) {
        if (level != ConnectionLevel.GREEN) {
            isVisible = true
        } else if (autoHideWhenGreen) {
            delay(2500L)
            isVisible = false
        } else {
            isVisible = true
        }
    }

    val ada = MaterialTheme.adaColors

    AnimatedVisibility(
        visible = isVisible,
        enter = expandVertically(animationSpec = tween(240)) + fadeIn(animationSpec = tween(240)),
        exit = shrinkVertically(animationSpec = tween(280)) + fadeOut(animationSpec = tween(240)),
    ) {
        val bg by animateColorAsState(
            targetValue = when (level) {
                ConnectionLevel.GREEN  -> ada.statusGoodBg
                ConnectionLevel.YELLOW -> ada.statusWarnBg
                ConnectionLevel.ORANGE -> ada.statusWarnBg
                ConnectionLevel.RED    -> ada.statusErrorBg
            },
            animationSpec = tween(280),
            label = "conn_bg",
        )
        val dot by animateColorAsState(
            targetValue = when (level) {
                ConnectionLevel.GREEN  -> ada.onlineDot
                ConnectionLevel.YELLOW -> ada.statusWarnDot
                ConnectionLevel.ORANGE -> ada.statusWarnDot
                ConnectionLevel.RED    -> ada.statusErrorDot
            },
            animationSpec = tween(280),
            label = "conn_dot",
        )
        val textColor by animateColorAsState(
            targetValue = when (level) {
                ConnectionLevel.GREEN  -> ada.statusGoodFg
                ConnectionLevel.YELLOW -> ada.statusWarnFg
                ConnectionLevel.ORANGE -> ada.statusWarnFg
                ConnectionLevel.RED    -> ada.statusErrorFg
            },
            animationSpec = tween(280),
            label = "conn_text",
        )

        val baseLabel = when (level) {
            ConnectionLevel.GREEN  -> stringResource(R.string.conn_green)
            ConnectionLevel.YELLOW -> stringResource(R.string.conn_yellow)
            ConnectionLevel.ORANGE -> stringResource(R.string.conn_orange)
            ConnectionLevel.RED    -> stringResource(R.string.conn_red)
        }
        val routeLabel = connectionRouteLabelRes(lastOutcome?.route)?.let { stringResource(it) }
        val label = if (routeLabel != null) {
            stringResource(R.string.conn_with_route, baseLabel, routeLabel)
        } else {
            baseLabel
        }

        Column(modifier = modifier.fillMaxWidth()) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(bg)
                    .padding(horizontal = 16.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(7.dp)
                        .clip(CircleShape)
                        .background(dot),
                )
                Text(
                    text = label,
                    style = MaterialTheme.typography.labelSmall,
                    color = textColor,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            HorizontalDivider(thickness = 1.dp, color = ada.hairline)
        }
    }
}
