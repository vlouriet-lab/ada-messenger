package com.ada.messenger.ui.components

import android.Manifest
import android.content.pm.PackageManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.Send
import androidx.compose.material.icons.outlined.AttachFile
import androidx.compose.material.icons.outlined.Mic
import androidx.compose.material.icons.outlined.Timer
import androidx.compose.material.icons.outlined.Videocam
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventTimeoutCancellationException
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalViewConfiguration
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import com.ada.messenger.R
import com.ada.messenger.ui.theme.adaColors
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import java.io.File

enum class MediaMode { VOICE, VIDEO }
enum class RecordState { IDLE, RECORDING, LOCKED }

@Composable
fun NewChatInputBar(
    modifier: Modifier = Modifier,
    text: String,
    onTextChanged: (String) -> Unit,
    onSendText: (Int?) -> Unit,
    onAttach: () -> Unit,
    onSendMedia: (File, MediaMode) -> Unit,
    recorderHelper: MediaRecorderHelper,
) {
    val context = LocalContext.current
    val density = LocalDensity.current
    val haptic = LocalHapticFeedback.current
    val cancelThresholdPx = with(density) { 64.dp.toPx() }
    val lockThresholdPx = with(density) { 56.dp.toPx() }
    val scope = rememberCoroutineScope()
    var mediaMode by remember { mutableStateOf(MediaMode.VOICE) }
    var recordState by remember { mutableStateOf(RecordState.IDLE) }
    var recordingSeconds by remember { mutableStateOf(0) }
    var ttlSecs by remember { mutableStateOf<Int?>(null) }

    // Video note flags — keep composable in tree until CameraX delivers the file
    var showVideoRecorder by remember { mutableStateOf(false) }
    var videoNoteCancelled by remember { mutableStateOf(false) }

    val permLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) { /* user taps again after granting */ }

    // ── Timer ──────────────────────────────────────────────────────────
    LaunchedEffect(recordState) {
        if (recordState != RecordState.IDLE) {
            recordingSeconds = 0
            while (recordState != RecordState.IDLE) {
                delay(1000L)
                recordingSeconds++
                val limit = if (mediaMode == MediaMode.VIDEO) 30 else 120
                if (recordingSeconds >= limit) {
                    if (mediaMode == MediaMode.VOICE) {
                        val file = recorderHelper.stopRecordingToFile()
                        recordState = RecordState.IDLE
                        if (file != null && file.length() > 0) onSendMedia(file, mediaMode)
                        else file?.let { MediaRecorderHelper.secureDelete(it) }
                    } else {
                        recordState = RecordState.IDLE
                    }
                }
            }
        }
    }

    // ── Actions ────────────────────────────────────────────────────────
    val startRecording = {
        val hasAudio = ContextCompat.checkSelfPermission(
            context, Manifest.permission.RECORD_AUDIO,
        ) == PackageManager.PERMISSION_GRANTED
        val hasCamera = ContextCompat.checkSelfPermission(
            context, Manifest.permission.CAMERA,
        ) == PackageManager.PERMISSION_GRANTED

        if (mediaMode == MediaMode.VOICE && hasAudio) {
            recordState = RecordState.RECORDING
            recorderHelper.startVoiceRecording {
                scope.launch { recordState = RecordState.IDLE }
            }
        } else if (mediaMode == MediaMode.VIDEO && hasAudio && hasCamera) {
            videoNoteCancelled = false
            showVideoRecorder = true
            recordState = RecordState.RECORDING
        } else {
            val needed = mutableListOf<String>()
            if (!hasAudio) needed += Manifest.permission.RECORD_AUDIO
            if (mediaMode == MediaMode.VIDEO && !hasCamera) needed += Manifest.permission.CAMERA
            permLauncher.launch(needed.toTypedArray())
        }
    }

    val stopAndSend = {
        val stateWas = recordState
        recordState = RecordState.IDLE
        if (stateWas != RecordState.IDLE && mediaMode == MediaMode.VOICE) {
            val file = recorderHelper.stopRecordingToFile()
            if (file != null && file.length() > 0) onSendMedia(file, mediaMode)
            else file?.let { MediaRecorderHelper.secureDelete(it) }
        }
    }

    val cancelRecording = {
        if (mediaMode == MediaMode.VIDEO) videoNoteCancelled = true
        recordState = RecordState.IDLE
        if (mediaMode == MediaMode.VOICE) recorderHelper.cancel()
    }

    val ada = MaterialTheme.adaColors

    // ── Layout ─────────────────────────────────────────────────────────
    Column(
        modifier = modifier
            .fillMaxWidth()
            .background(ada.navSurface),
    ) {
        // Circular CameraX preview + recorder overlay for video notes
        if (showVideoRecorder) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 8.dp),
                contentAlignment = Alignment.Center,
            ) {
                VideoNoteRecorder(
                    isRecording = recordState != RecordState.IDLE,
                    recordingSeconds = recordingSeconds,
                    onFileReady = { file ->
                        showVideoRecorder = false
                        if (file != null && !videoNoteCancelled && file.length() > 0) {
                            onSendMedia(file, MediaMode.VIDEO)
                        } else {
                            file?.let { MediaRecorderHelper.secureDelete(it) }
                        }
                    },
                )
            }
        }

        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 10.dp, vertical = 8.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (recordState == RecordState.IDLE) {
                // Floating capsule composer
                Surface(
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 44.dp, max = 136.dp),
                    shape = RoundedCornerShape(22.dp),
                    color = ada.composerBg,
                    border = BorderStroke(1.dp, ada.composerBorder),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(start = 4.dp, end = 6.dp, top = 2.dp, bottom = 2.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        IconButton(
                            onClick = onAttach,
                            modifier = Modifier.size(38.dp),
                        ) {
                            Icon(
                                imageVector = Icons.Outlined.AttachFile,
                                contentDescription = stringResource(R.string.chat_action_attach),
                                tint = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.size(20.dp),
                            )
                        }

                        Box(
                            modifier = Modifier
                                .weight(1f)
                                .padding(vertical = 10.dp, horizontal = 2.dp),
                            contentAlignment = Alignment.CenterStart,
                        ) {
                            if (text.isEmpty()) {
                                Text(
                                    text = stringResource(R.string.chat_input_hint),
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.72f),
                                )
                            }
                            BasicTextField(
                                value = text,
                                onValueChange = onTextChanged,
                                modifier = Modifier.fillMaxWidth(),
                                textStyle = MaterialTheme.typography.bodyMedium.copy(
                                    color = MaterialTheme.colorScheme.onSurface,
                                ),
                                cursorBrush = SolidColor(MaterialTheme.colorScheme.primary),
                                maxLines = 5,
                            )
                        }

                        // Compact disappearing-message timer control
                        val ttlLabel = when (ttlSecs) {
                            30 -> "30s"
                            3600 -> "1h"
                            86400 -> "24h"
                            else -> null
                        }
                        if (ttlLabel != null) {
                            Surface(
                                shape = RoundedCornerShape(12.dp),
                                color = MaterialTheme.colorScheme.primaryContainer,
                                modifier = Modifier
                                    .padding(start = 4.dp)
                                    .clip(RoundedCornerShape(12.dp))
                                    .clickable {
                                        ttlSecs = when (ttlSecs) {
                                            30 -> 3600
                                            3600 -> 86400
                                            else -> null
                                        }
                                    },
                            ) {
                                Row(
                                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(3.dp),
                                ) {
                                    Icon(
                                        imageVector = Icons.Outlined.Timer,
                                        contentDescription = "TTL",
                                        tint = MaterialTheme.colorScheme.onPrimaryContainer,
                                        modifier = Modifier.size(13.dp),
                                    )
                                    Text(
                                        text = ttlLabel,
                                        style = MaterialTheme.typography.labelSmall,
                                        fontWeight = FontWeight.SemiBold,
                                        color = MaterialTheme.colorScheme.onPrimaryContainer,
                                    )
                                }
                            }
                        } else {
                            IconButton(
                                onClick = { ttlSecs = 30 },
                                modifier = Modifier.size(34.dp),
                            ) {
                                Icon(
                                    imageVector = Icons.Outlined.Timer,
                                    contentDescription = "TTL",
                                    tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.65f),
                                    modifier = Modifier.size(19.dp),
                                )
                            }
                        }
                    }
                }
            } else {
                // Recording indicator capsule
                val mins = recordingSeconds / 60
                val secs = recordingSeconds % 60
                val timeStr = "%d:%02d".format(mins, secs)

                Surface(
                    modifier = Modifier
                        .weight(1f)
                        .heightIn(min = 44.dp),
                    shape = RoundedCornerShape(22.dp),
                    color = ada.statusErrorBg,
                    border = BorderStroke(1.dp, ada.statusErrorDot.copy(alpha = 0.35f)),
                ) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(
                            modifier = Modifier
                                .size(8.dp)
                                .clip(CircleShape)
                                .background(ada.statusErrorDot),
                        )
                        Spacer(Modifier.width(8.dp))
                        Text(
                            text = timeStr,
                            style = MaterialTheme.typography.labelLarge,
                            color = ada.statusErrorFg,
                            modifier = Modifier.weight(1f),
                        )

                        if (recordState == RecordState.LOCKED) {
                            IconButton(
                                onClick = cancelRecording,
                                modifier = Modifier.size(32.dp),
                            ) {
                                Icon(
                                    imageVector = Icons.Rounded.Close,
                                    contentDescription = stringResource(R.string.button_cancel),
                                    tint = ada.statusErrorFg,
                                    modifier = Modifier.size(18.dp),
                                )
                            }
                            Spacer(Modifier.width(4.dp))
                            FilledIconButton(
                                onClick = stopAndSend,
                                modifier = Modifier.size(34.dp),
                                colors = IconButtonDefaults.filledIconButtonColors(
                                    containerColor = MaterialTheme.colorScheme.primary,
                                    contentColor = MaterialTheme.colorScheme.onPrimary,
                                ),
                            ) {
                                Icon(
                                    imageVector = Icons.AutoMirrored.Rounded.Send,
                                    contentDescription = stringResource(R.string.chat_action_send),
                                    modifier = Modifier.size(17.dp),
                                )
                            }
                        } else {
                            Text(
                                text = stringResource(R.string.chat_swipe_cancel_lock_hint),
                                color = ada.statusErrorFg.copy(alpha = 0.75f),
                                style = MaterialTheme.typography.labelSmall,
                            )
                        }
                    }
                }
            }

            // Primary action button: Send or Voice/Video recorder
            if (text.isNotBlank() && recordState == RecordState.IDLE) {
                FilledIconButton(
                    onClick = { onSendText(ttlSecs) },
                    modifier = Modifier.size(44.dp),
                    shape = CircleShape,
                    colors = IconButtonDefaults.filledIconButtonColors(
                        containerColor = MaterialTheme.colorScheme.primary,
                        contentColor = MaterialTheme.colorScheme.onPrimary,
                    ),
                ) {
                    Icon(
                        imageVector = Icons.AutoMirrored.Rounded.Send,
                        contentDescription = stringResource(R.string.chat_action_send),
                        modifier = Modifier.size(20.dp),
                    )
                }
            } else if (recordState != RecordState.LOCKED) {
                val vcConfig = LocalViewConfiguration.current
                Box(
                    modifier = Modifier
                        .size(44.dp)
                        .clip(CircleShape)
                        .background(
                            if (recordState == RecordState.IDLE) MaterialTheme.colorScheme.surfaceVariant
                            else MaterialTheme.colorScheme.error,
                        )
                        .pointerInput(mediaMode) {
                            awaitEachGesture {
                                awaitFirstDown()
                                var isLongPress = false
                                try {
                                    withTimeout(vcConfig.longPressTimeoutMillis) {
                                        val up = waitForUpOrCancellation()
                                        if (up != null) {
                                            up.consume()
                                            mediaMode = if (mediaMode == MediaMode.VOICE) MediaMode.VIDEO else MediaMode.VOICE
                                        }
                                    }
                                } catch (_: PointerEventTimeoutCancellationException) {
                                    isLongPress = true
                                    haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                    startRecording()
                                }

                                if (isLongPress) {
                                    var dragX = 0f
                                    var dragY = 0f
                                    var lockedOrCanceled = false

                                    while (true) {
                                        val event = awaitPointerEvent()
                                        val change = event.changes.firstOrNull() ?: break

                                        if (!change.pressed) {
                                            change.consume()
                                            if (!lockedOrCanceled) stopAndSend()
                                            break
                                        }

                                        dragX += change.positionChange().x
                                        dragY += change.positionChange().y

                                        if (!lockedOrCanceled) {
                                            if (dragX < -cancelThresholdPx) {
                                                lockedOrCanceled = true
                                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                cancelRecording()
                                            } else if (dragY < -lockThresholdPx) {
                                                lockedOrCanceled = true
                                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                recordState = RecordState.LOCKED
                                            }
                                        }
                                        change.consume()
                                    }
                                }
                            }
                        },
                    contentAlignment = Alignment.Center,
                ) {
                    val icon = if (mediaMode == MediaMode.VOICE) Icons.Outlined.Mic else Icons.Outlined.Videocam
                    Icon(
                        imageVector = icon,
                        contentDescription = stringResource(R.string.chat_action_voice_message),
                        tint = if (recordState == RecordState.IDLE) MaterialTheme.colorScheme.onSurfaceVariant
                        else MaterialTheme.colorScheme.onError,
                        modifier = Modifier.size(21.dp),
                    )
                }
            }
        }
    }
}
