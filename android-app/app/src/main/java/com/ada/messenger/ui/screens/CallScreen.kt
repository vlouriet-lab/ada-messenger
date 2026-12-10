package com.ada.messenger.ui.screens

import android.Manifest
import android.app.Activity
import android.app.PictureInPictureParams
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioManager
import android.media.RingtoneManager
import android.media.ToneGenerator
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.util.Rational
import android.view.ViewGroup
import android.view.WindowManager
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.outlined.Call
import androidx.compose.ui.draw.clip
import com.ada.messenger.ui.components.PeerAvatar
import com.ada.messenger.ui.theme.adaColors
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.CallMade
import androidx.compose.material.icons.automirrored.filled.CallReceived
import androidx.compose.material.icons.automirrored.filled.ScreenShare
import androidx.compose.material.icons.automirrored.filled.StopScreenShare
import androidx.compose.material.icons.automirrored.filled.VolumeDown
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.ada.messenger.core.ActiveCallInfo
import com.ada.messenger.core.AdaCoreViewModel
import com.ada.messenger.core.CallState
import com.ada.messenger.core.IncomingCallInfo
import com.ada.messenger.core.WebRTCBridge
import com.ada.messenger.R
import kotlinx.coroutines.delay
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import com.ada.messenger.core.CallLogEntry
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import androidx.compose.ui.draw.blur
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.core.content.ContextCompat
import android.media.projection.MediaProjectionManager
import org.webrtc.EglBase
import org.webrtc.RendererCommon
import org.webrtc.SurfaceViewRenderer

// ─────────────────────────────────────────────────────────────────────────────
// CallScreen — shown when there is an incoming or active call
// Navigation destination: "call"
// ─────────────────────────────────────────────────────────────────────────────

@Composable
fun CallScreen(
    viewModel: AdaCoreViewModel,
    onFinish: () -> Unit,
) {
    val incomingCall by viewModel.incomingCall.collectAsState()
    val activeCall   by viewModel.activeCall.collectAsState()
    val context = LocalContext.current
    val activity = context as? Activity

    // ── Keep screen on for entire call (incoming + active) ────────────────
    DisposableEffect(Unit) {
        activity?.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        onDispose {
            activity?.window?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }

    // ── Ringtone + vibration for incoming call ────────────────────────────
    DisposableEffect(incomingCall != null) {
        if (incomingCall == null) return@DisposableEffect onDispose {}
        // Use MediaPlayer instead of Ringtone so isLooping works on all API levels.
        // Ringtone.isLooping was only added in API 28; MediaPlayer.isLooping works from API 1.
        val ringtoneUri = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
        val mp = try {
            android.media.MediaPlayer().apply {
                setDataSource(context, ringtoneUri)
                setAudioAttributes(
                    android.media.AudioAttributes.Builder()
                        .setUsage(android.media.AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
                        .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()
                )
                isLooping = true
                prepare()
                start()
            }
        } catch (e: Exception) {
            android.util.Log.w("CallScreen", "Failed to start ringtone: ${e.message}", e)
            null
        }

        // Vibration pattern: 0ms delay, 500ms on, 250ms off, repeat from index 0
        val vibrationPattern = longArrayOf(0, 500, 250)
        val vibrator: Vibrator? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (context.getSystemService(VibratorManager::class.java))?.defaultVibrator
        } else {
            @Suppress("DEPRECATION")
            context.getSystemService(Vibrator::class.java)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            vibrator?.vibrate(
                VibrationEffect.createWaveform(vibrationPattern, 0) // repeat from index 0
            )
        } else {
            @Suppress("DEPRECATION")
            vibrator?.vibrate(vibrationPattern, 0)
        }

        onDispose {
            mp?.stop()
            mp?.release()
            vibrator?.cancel()
        }
    }

    // ── Ringback tone for outgoing call (гудки) ──────────────────────────
    // Play while activeCall.state is Initiating or Ringing (not yet Active).
    val isRinging = activeCall?.state?.let { it == CallState.Initiating || it == CallState.Ringing } == true
    DisposableEffect(isRinging) {
        if (!isRinging) return@DisposableEffect onDispose {}
        val toneGen = try {
            ToneGenerator(AudioManager.STREAM_VOICE_CALL, ToneGenerator.MAX_VOLUME)
        } catch (e: Exception) { null }
        toneGen?.startTone(ToneGenerator.TONE_SUP_RINGTONE, -1)
        onDispose {
            toneGen?.stopTone()
            toneGen?.release()
        }
    }

    // Track whether a call was ever active so we don't auto-dismiss on cold entry
    var hadCallActivity by remember { mutableStateOf(incomingCall != null || activeCall != null) }
    LaunchedEffect(incomingCall, activeCall) {
        if (incomingCall != null || activeCall != null) hadCallActivity = true
    }

    // auto-dismiss only after a call has ended (not on cold open from nav bar)
    LaunchedEffect(incomingCall, activeCall, hadCallActivity) {
        if (hadCallActivity && incomingCall == null && activeCall == null) {
            onFinish()
        }
    }

    // If opened from nav bar with no call — show call history
    if (!hadCallActivity && incomingCall == null && activeCall == null) {
        val callHistory by viewModel.callHistory.collectAsState()
        LaunchedEffect(Unit) { viewModel.refreshCallHistory() }
        CallHistoryScreen(history = callHistory, onBack = onFinish)
        return
    }

    // Permission launcher for microphone — needed before accepting a call
    var pendingAnswerCallId by remember { mutableStateOf<String?>(null) }
    var pendingAnswerPeerId by remember { mutableStateOf<String?>(null) }
    var pendingAnswerHasVideo by remember { mutableStateOf(false) }

    // Launcher that requests both MIC and CAMERA together for video calls
    val multiPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { results ->
        val micOk = results[Manifest.permission.RECORD_AUDIO] == true
        val camOk = results[Manifest.permission.CAMERA] ?: true  // true if not requested
        if (micOk && camOk) {
            val cid = pendingAnswerCallId
            val pid = pendingAnswerPeerId
            if (cid != null && pid != null) viewModel.answerCall(cid, pid)
        }
        pendingAnswerCallId  = null
        pendingAnswerPeerId  = null
        pendingAnswerHasVideo = false
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(MaterialTheme.colorScheme.background),
        contentAlignment = Alignment.Center
    ) {
        when {
            // Active call takes priority — once user taps Accept, _activeCall is set immediately
            // so we switch to ActiveCallView without waiting for SDP exchange to complete.
            activeCall != null -> ActiveCallView(
                info = activeCall!!,
                viewModel = viewModel,
                onHangup = { viewModel.hangup(activeCall!!.callIdHex, activeCall!!.peerIdB64) },
                onMuteChanged = { muted -> viewModel.setMuted(muted) },
                onSpeakerChanged = { speaker -> viewModel.setSpeaker(speaker) },
                onSwitchCamera = { viewModel.switchCamera() },
                onVideoEnabled = { enabled -> viewModel.setVideoEnabled(enabled) },
            )
            incomingCall != null -> IncomingCallView(
                info = incomingCall!!,
                onAnswer = {
                    val incoming = incomingCall ?: return@IncomingCallView
                    val neededPerms = buildList {
                        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO)
                            != PackageManager.PERMISSION_GRANTED) add(Manifest.permission.RECORD_AUDIO)
                        if (incoming.hasVideo && ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA)
                            != PackageManager.PERMISSION_GRANTED) add(Manifest.permission.CAMERA)
                    }
                    if (neededPerms.isEmpty()) {
                        viewModel.answerCall(incoming.callIdHex, incoming.peerIdB64)
                    } else {
                        pendingAnswerCallId   = incoming.callIdHex
                        pendingAnswerPeerId   = incoming.peerIdB64
                        pendingAnswerHasVideo = incoming.hasVideo
                        multiPermLauncher.launch(neededPerms.toTypedArray())
                    }
                },
                onDecline = { viewModel.declineCall() },
            )
            else -> CircularProgressIndicator()
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Incoming call UI
// ─────────────────────────────────────────────────────────────────────────────

@Composable
private fun IncomingCallView(
    info: IncomingCallInfo,
    onAnswer: () -> Unit,
    onDecline: () -> Unit,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(24.dp),
        modifier = Modifier.padding(32.dp)
    ) {
        // V-13: Pulsating ripple rings around avatar
        val infiniteTransition = rememberInfiniteTransition(label = "ripple")
        val ring1 = infiniteTransition.animateFloat(
            initialValue = 0.4f, targetValue = 0f,
            animationSpec = infiniteRepeatable(tween(1500), RepeatMode.Restart),
            label = "ring1",
        )
        val ring2 = infiniteTransition.animateFloat(
            initialValue = 0.3f, targetValue = 0f,
            animationSpec = infiniteRepeatable(tween(1500, delayMillis = 500), RepeatMode.Restart),
            label = "ring2",
        )
        val ringColor = MaterialTheme.colorScheme.primary

        Box(contentAlignment = Alignment.Center) {
            // Outer ring
            Box(
                modifier = Modifier
                    .size(140.dp)
                    .border(
                        width = 3.dp,
                        color = ringColor.copy(alpha = ring2.value),
                        shape = CircleShape,
                    ),
            )
            // Inner ring
            Box(
                modifier = Modifier
                    .size(120.dp)
                    .border(
                        width = 3.dp,
                        color = ringColor.copy(alpha = ring1.value),
                        shape = CircleShape,
                    ),
            )
            Icon(
                imageVector = Icons.Default.Person,
                contentDescription = null,
                modifier = Modifier.size(96.dp),
                tint = MaterialTheme.colorScheme.primary
            )
        }

        Text(
            text = info.displayName.ifEmpty { info.peerIdB64.take(8) + "…" },
            style = MaterialTheme.typography.titleLarge,
            fontWeight = FontWeight.Bold
        )

        Text(
            text = if (info.hasVideo) stringResource(R.string.notification_incoming_video_call) else stringResource(R.string.call_screen_incoming_audio_call),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant
        )

        Spacer(Modifier.height(16.dp))

        Row(
            horizontalArrangement = Arrangement.spacedBy(48.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            CallActionButton(
                icon = Icons.Default.CallEnd,
                tint = MaterialTheme.colorScheme.error,
                label = stringResource(R.string.call_action_reject),
                onClick = onDecline
            )
            CallActionButton(
                icon = if (info.hasVideo) Icons.Default.Videocam else Icons.Default.Call,
                tint = MaterialTheme.colorScheme.primary,
                label = stringResource(R.string.call_action_answer),
                onClick = onAnswer
            )
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Active call UI
// ─────────────────────────────────────────────────────────────────────────────

/**
 * Single shared EglBase for the lifetime of the process.
 * Sharing one EglBase context between both renderers avoids context-share conflicts.
 */
private val sharedEglBase: EglBase by lazy { WebRTCBridge.getOrCreateSharedEglBase() }

@Composable
private fun ActiveCallView(
    info: ActiveCallInfo,
    viewModel: AdaCoreViewModel,
    onHangup: () -> Unit,
    onMuteChanged: (Boolean) -> Unit,
    onSpeakerChanged: (Boolean) -> Unit,
    onSwitchCamera: () -> Unit,
    onVideoEnabled: (Boolean) -> Unit,
) {
    val audioOutputRoute by viewModel.audioOutputRoute.collectAsState()
    val availableAudioRoutes by viewModel.availableAudioRoutes.collectAsState()
    var isMuted        by remember { mutableStateOf(false) }
    var isVideoEnabled by remember { mutableStateOf(true) }
    val isScreenSharing by viewModel.isScreenSharing.collectAsState()
    val myPeerId by viewModel.myPeerId.collectAsState()
    var elapsed        by remember { mutableStateOf(0L) }
    var controlsVisible by remember { mutableStateOf(true) }

    // Dedicated terminal state card for Failed / Unavailable calls
    if (info.state == CallState.Failed || info.state == CallState.Unavailable) {
        val isUnavailable = info.state == CallState.Unavailable
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
            modifier = Modifier
                .fillMaxSize()
                .padding(32.dp),
        ) {
            Spacer(Modifier.weight(1f))
            Icon(
                imageVector = if (isUnavailable) Icons.Default.WifiOff else Icons.Default.CallEnd,
                contentDescription = null,
                modifier = Modifier.size(72.dp),
                tint = if (isUnavailable) Color(0xFFFFB300) else MaterialTheme.colorScheme.error,
            )
            Text(
                text = info.displayName.ifEmpty { info.peerIdB64.take(8) + "…" },
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.Bold,
            )
            Text(
                text = if (isUnavailable) "Звонок недоступен" else "Звонок не состоялся",
                style = MaterialTheme.typography.titleMedium,
                color = if (isUnavailable) Color(0xFFFFB300) else MaterialTheme.colorScheme.error,
            )
            Text(
                text = info.failureReason ?: if (isUnavailable) {
                    "Сейчас недоступен realtime-маршрут для звонков (offline или только mailbox-мост)."
                } else {
                    "Соединение не установлено или было прервано."
                },
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Spacer(Modifier.height(8.dp))
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                if (info.groupIdHex.isNullOrBlank() && info.peerIdB64.isNotBlank()) {
                    FilledTonalButton(
                        onClick = {
                            if (info.hasVideo) {
                                viewModel.startVideoCall(info.peerIdB64) {}
                            } else {
                                viewModel.startAudioCall(info.peerIdB64) {}
                            }
                        },
                    ) {
                        Icon(Icons.Default.Refresh, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Повторить")
                    }
                }
                Button(onClick = { viewModel.dismissTerminalCall() }) {
                    Text("Закрыть")
                }
            }
            Spacer(Modifier.weight(1f))
        }
        return
    }
    val groupCallLink = remember(info.groupIdHex, info.callSessionId, info.hasVideo) {
        if (!info.groupIdHex.isNullOrBlank() && !info.callSessionId.isNullOrBlank()) {
            viewModel.buildGroupCallDeepLink(info.groupIdHex, info.callSessionId, info.hasVideo)
        } else {
            null
        }
    }
    val remoteParticipants = remember(info.participants, myPeerId, info.peerIdB64) {
        buildList {
            info.participants
                .distinct()
                .filterNot { it == myPeerId }
                .forEach(::add)
            if (info.peerIdB64.isNotBlank() && info.peerIdB64 != myPeerId && info.peerIdB64 !in this) {
                add(info.peerIdB64)
            }
        }
    }
    var selectedRemotePeerId by remember(info.callSessionId, remoteParticipants) {
        mutableStateOf(remoteParticipants.firstOrNull())
    }
    LaunchedEffect(info.callSessionId, remoteParticipants) {
        if (selectedRemotePeerId !in remoteParticipants) {
            selectedRemotePeerId = remoteParticipants.firstOrNull()
        }
    }
    LaunchedEffect(info.callSessionId, selectedRemotePeerId, remoteParticipants) {
        viewModel.selectRemoteVideoPeer(selectedRemotePeerId ?: remoteParticipants.firstOrNull())
    }
    // Auto-hide controls after 4 s of inactivity; timer resets each time they become visible
    LaunchedEffect(controlsVisible) {
        if (controlsVisible) {
            delay(4_000L)
            controlsVisible = false
        }
    }

    val activity = LocalContext.current as? Activity
    val context = LocalContext.current

    // V-16: Auto-enter PiP when user swipes away during an active video call (Android 12+)
    if (info.hasVideo && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        DisposableEffect(Unit) {
            val params = PictureInPictureParams.Builder()
                .setAspectRatio(Rational(16, 9))
                .setAutoEnterEnabled(true)
                .build()
            activity?.setPictureInPictureParams(params)
            onDispose {
                // Disable auto-PiP when leaving call screen
                try {
                    val resetParams = PictureInPictureParams.Builder()
                        .setAutoEnterEnabled(false)
                        .build()
                    activity?.setPictureInPictureParams(resetParams)
                } catch (_: Exception) {}
            }
        }
    }

    // Screen share launcher — requests MediaProjection permission from the user
    val projectionManager = context.getSystemService(MediaProjectionManager::class.java)
    val screenShareLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result ->
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            viewModel.startScreenShare(data)
        }
    }

    val isActive = info.state == CallState.Active
    LaunchedEffect(info.state) {
        elapsed = 0L
        if (!isActive) return@LaunchedEffect
        while (true) { delay(1000L); elapsed++ }
    }

    // Anti-Deanon IP Shield v2: poll actual runtime media route per participant from core.
    val turnSettings by viewModel.turnSettings.collectAsState()
    val peerRoutes = remember { mutableStateMapOf<String, com.ada.messenger.core.DirectP2pStatus>() }
    val primaryPeerId = selectedRemotePeerId ?: info.peerIdB64
    LaunchedEffect(info.callIdHex, remoteParticipants, info.peerIdB64) {
        val peersToWatch = buildList {
            if (info.peerIdB64.isNotBlank()) add(info.peerIdB64)
            remoteParticipants.forEach { if (it.isNotBlank() && it !in this) add(it) }
        }
        while (true) {
            for (pid in peersToWatch) {
                viewModel.getDirectP2pStatus(pid)?.let { peerRoutes[pid] = it }
            }
            delay(1_500L)
        }
    }
    val primaryStatus = peerRoutes[primaryPeerId]
    val effectiveRouteKind = when {
        primaryStatus?.route == "direct_p2p" -> "direct_p2p"
        turnSettings.usesThirdPartyTurn -> "third_party_turn"
        else -> "relay"
    }
    val routeBadgeText = when (effectiveRouteKind) {
        "direct_p2p" -> "⚡ Прямой P2P"
        "third_party_turn" -> "🌐 Сторонний TURN"
        else -> "🛡️ Реле"
    }

    if (info.hasVideo) {
        // ── Video call layout ─────────────────────────────────────────────
        // Remote video fills the screen; self-view is a small PiP in the corner.
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(Color.Black)
                .clickable(
                    indication = null,
                    interactionSource = remember { MutableInteractionSource() }
                ) { controlsVisible = !controlsVisible }
        ) {

            val remoteRenderer = remember { mutableStateOf<SurfaceViewRenderer?>(null) }
            val localRenderer = remember { mutableStateOf<SurfaceViewRenderer?>(null) }

            // Connect / disconnect remote and local sinks with call lifecycle
            DisposableEffect(Unit) {
                onDispose {
                    viewModel.setRemoteVideoSink(null)
                    remoteRenderer.value?.release()
                    viewModel.setLocalVideoSink(null)
                    localRenderer.value?.release()
                }
            }
            LaunchedEffect(remoteRenderer.value) {
                remoteRenderer.value?.let { viewModel.setRemoteVideoSink(it) }
            }
            LaunchedEffect(localRenderer.value) {
                localRenderer.value?.let { viewModel.setLocalVideoSink(it) }
            }

            val isGroupGrid = remoteParticipants.size >= 2 || info.participants.size >= 3
            if (isGroupGrid) {
                // ── Unified 2x2 (3–4) / 2x3 (5–6) Grid Layout for Group Video Calls (up to 6 participants) ──
                val gridRemotePeers = remoteParticipants.take(5)
                val gridCells: List<String?> = gridRemotePeers + listOf(null) // null = local self-view
                val gridRows = gridCells.chunked(2)
                Column(
                    modifier = Modifier
                        .fillMaxSize()
                        .padding(horizontal = 8.dp, vertical = 72.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    gridRows.forEach { rowItems ->
                        Row(
                            modifier = Modifier.weight(1f).fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            rowItems.forEach { cellPeerId ->
                                if (cellPeerId == null) {
                                    // Local self-view cell
                                    Box(
                                        modifier = Modifier
                                            .weight(1f)
                                            .fillMaxHeight()
                                            .clip(RoundedCornerShape(12.dp))
                                            .background(Color(0xFF1E1E1E))
                                            .border(1.dp, Color.DarkGray, RoundedCornerShape(12.dp)),
                                    ) {
                                        AndroidView(
                                            factory = { ctx ->
                                                SurfaceViewRenderer(ctx).also { r ->
                                                    r.layoutParams = ViewGroup.LayoutParams(
                                                        ViewGroup.LayoutParams.MATCH_PARENT,
                                                        ViewGroup.LayoutParams.MATCH_PARENT,
                                                    )
                                                    r.init(sharedEglBase.eglBaseContext, null)
                                                    r.setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FILL)
                                                    r.setMirror(true)
                                                    localRenderer.value = r
                                                }
                                            },
                                            modifier = Modifier.fillMaxSize(),
                                        )
                                        Text(
                                            text = stringResource(R.string.call_self_view_label),
                                            style = MaterialTheme.typography.labelSmall,
                                            color = Color.White,
                                            modifier = Modifier
                                                .align(Alignment.BottomStart)
                                                .background(Color.Black.copy(alpha = 0.6f), RoundedCornerShape(topEnd = 6.dp))
                                                .padding(horizontal = 8.dp, vertical = 4.dp),
                                        )
                                    }
                                } else {
                                    val isPrimaryCell = cellPeerId == (selectedRemotePeerId ?: gridRemotePeers.firstOrNull())
                                    val cellLabel = viewModel.getContactAlias(cellPeerId).ifBlank {
                                        if (cellPeerId == info.peerIdB64 && info.displayName.isNotBlank()) info.displayName
                                        else cellPeerId.take(8) + "…"
                                    }
                                    Box(
                                        modifier = Modifier
                                            .weight(1f)
                                            .fillMaxHeight()
                                            .clip(RoundedCornerShape(12.dp))
                                            .background(if (isPrimaryCell) Color(0xFF1E1E1E) else Color(0xFF252525))
                                            .border(
                                                width = if (isPrimaryCell && info.state == CallState.Active) 2.dp else 1.dp,
                                                color = if (isPrimaryCell && info.state == CallState.Active) Color(0xFF66BB6A) else Color.DarkGray,
                                                shape = RoundedCornerShape(12.dp),
                                            )
                                            .clickable { selectedRemotePeerId = cellPeerId },
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        if (isPrimaryCell) {
                                            AndroidView(
                                                factory = { ctx ->
                                                    SurfaceViewRenderer(ctx).also { r ->
                                                        r.layoutParams = ViewGroup.LayoutParams(
                                                            ViewGroup.LayoutParams.MATCH_PARENT,
                                                            ViewGroup.LayoutParams.MATCH_PARENT,
                                                        )
                                                        r.init(sharedEglBase.eglBaseContext, null)
                                                        r.setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FILL)
                                                        remoteRenderer.value = r
                                                    }
                                                },
                                                modifier = Modifier.fillMaxSize(),
                                            )
                                        } else {
                                            PeerAvatar(peerId = cellPeerId, size = 56.dp)
                                        }
                                        Text(
                                            text = cellLabel,
                                            style = MaterialTheme.typography.labelSmall,
                                            color = Color.White,
                                            modifier = Modifier
                                                .align(Alignment.BottomStart)
                                                .background(Color.Black.copy(alpha = 0.6f), RoundedCornerShape(topEnd = 6.dp))
                                                .padding(horizontal = 8.dp, vertical = 4.dp),
                                        )
                                    }
                                }
                            }
                            if (rowItems.size == 1) {
                                Spacer(Modifier.weight(1f))
                            }
                        }
                    }
                }
            } else {
                // ── 1-on-1 Layout: Remote video full screen + PiP in corner ──
                AndroidView(
                    factory = { ctx ->
                        SurfaceViewRenderer(ctx).also { r ->
                            r.layoutParams = ViewGroup.LayoutParams(
                                ViewGroup.LayoutParams.MATCH_PARENT,
                                ViewGroup.LayoutParams.MATCH_PARENT,
                            )
                            r.init(sharedEglBase.eglBaseContext, null)
                            r.setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FILL)
                            remoteRenderer.value = r
                        }
                    },
                    modifier = Modifier
                        .fillMaxSize()
                        .then(
                            if (controlsVisible && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S)
                                Modifier.blur(8.dp)
                            else Modifier
                        )
                )

                // Self-view (local camera) — PiP bottom-end corner
                Box(
                    modifier = Modifier
                        .align(Alignment.BottomEnd)
                        .padding(end = 16.dp, bottom = 120.dp)
                        .size(width = 100.dp, height = 140.dp)
                        .background(Color.Black, shape = MaterialTheme.shapes.medium)
                ) {
                    AndroidView(
                        factory = { ctx ->
                            SurfaceViewRenderer(ctx).also { r ->
                                r.layoutParams = ViewGroup.LayoutParams(
                                    ViewGroup.LayoutParams.MATCH_PARENT,
                                    ViewGroup.LayoutParams.MATCH_PARENT,
                                )
                                r.init(sharedEglBase.eglBaseContext, null)
                                r.setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FILL)
                                r.setMirror(true)   // selfie mirror
                                localRenderer.value = r
                            }
                        },
                        modifier = Modifier.fillMaxSize()
                    )
                }
            }

            // Status overlay (top)
            AnimatedVisibility(
                visible = controlsVisible,
                enter = fadeIn(),
                exit = fadeOut(),
                modifier = Modifier.align(Alignment.TopCenter),
            ) {
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    modifier = Modifier.padding(top = 48.dp)
                ) {
                    Text(
                        text = info.displayName.ifEmpty { info.peerIdB64.take(8) + "…" },
                        color = Color.White,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        text = when (info.state) {
                            CallState.Initiating, CallState.Connecting -> stringResource(R.string.call_state_connecting)
                            CallState.Ringing -> stringResource(R.string.call_state_ringing)
                            CallState.Reconnecting -> "Переподключение…"
                            else -> formatElapsed(elapsed)
                        },
                        color = if (info.state == CallState.Reconnecting) Color(0xFFFFD54F) else Color.White.copy(alpha = 0.8f),
                        style = MaterialTheme.typography.headlineSmall,
                        fontWeight = FontWeight.Light,
                    )
                    CallRouteBadgeAndToggle(
                        routeText = routeBadgeText,
                        status = primaryStatus,
                        darkOverlay = true,
                        onGrantSession = { if (primaryPeerId.isNotBlank()) viewModel.grantEphemeralDirectP2p(primaryPeerId) },
                        onRevokeSession = { if (primaryPeerId.isNotBlank()) viewModel.revokeEphemeralDirectP2p(primaryPeerId) },
                    )
                    GroupCallParticipantStrip(
                        participants = remoteParticipants,
                        currentPeerId = info.peerIdB64,
                        currentDisplayName = info.displayName,
                        selectedPeerId = selectedRemotePeerId,
                        peerRoutes = peerRoutes,
                        usesThirdPartyTurn = turnSettings.usesThirdPartyTurn,
                        onSelected = { selectedRemotePeerId = it },
                        modifier = Modifier.padding(top = 12.dp),
                    )
                }
            }

            // Controls overlay (bottom) — two rows for video calls
            AnimatedVisibility(
                visible = controlsVisible,
                enter = fadeIn(),
                exit = fadeOut(),
                modifier = Modifier.align(Alignment.BottomCenter),
            ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(bottom = 32.dp, start = 8.dp, end = 8.dp),
            ) {
                // Row 1: utility controls
                Row(
                    horizontalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterHorizontally),
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    // Mute mic
                    SmallCallToggle(
                        icon = if (isMuted) Icons.Default.MicOff else Icons.Default.Mic,
                        label = if (isMuted) stringResource(R.string.call_action_unmute_mic) else stringResource(R.string.call_action_mute_mic),
                        active = isMuted,
                        onClick = { isMuted = !isMuted; onMuteChanged(isMuted) }
                    )
                    // Camera mute
                    SmallCallToggle(
                        icon = if (isVideoEnabled) Icons.Default.Videocam else Icons.Default.VideocamOff,
                        label = if (isVideoEnabled) stringResource(R.string.call_action_camera_on) else stringResource(R.string.call_action_camera_off),
                        active = !isVideoEnabled,
                        onClick = { isVideoEnabled = !isVideoEnabled; onVideoEnabled(isVideoEnabled) }
                    )
                    // Switch camera
                    SmallCallToggle(
                        icon = Icons.Default.FlipCameraAndroid,
                        label = stringResource(R.string.call_action_flip),
                        active = false,
                        onClick = onSwitchCamera
                    )
                    // Audio output route (Earpiece / Speaker / Bluetooth)
                    val videoAudioIcon = when (audioOutputRoute) {
                        WebRTCBridge.AudioOutputRoute.BLUETOOTH -> Icons.Default.BluetoothAudio
                        WebRTCBridge.AudioOutputRoute.SPEAKER -> Icons.AutoMirrored.Filled.VolumeUp
                        WebRTCBridge.AudioOutputRoute.EARPIECE -> Icons.AutoMirrored.Filled.VolumeDown
                    }
                    val videoAudioLabel = when (audioOutputRoute) {
                        WebRTCBridge.AudioOutputRoute.BLUETOOTH -> "Bluetooth"
                        WebRTCBridge.AudioOutputRoute.SPEAKER -> "Динамик"
                        WebRTCBridge.AudioOutputRoute.EARPIECE -> "Наушник"
                    }
                    SmallCallToggle(
                        icon = videoAudioIcon,
                        label = videoAudioLabel,
                        active = audioOutputRoute != WebRTCBridge.AudioOutputRoute.EARPIECE,
                        onClick = { viewModel.cycleAudioOutputRoute() },
                    )
                    // Screen share
                    SmallCallToggle(
                        icon = if (isScreenSharing) Icons.AutoMirrored.Filled.StopScreenShare else Icons.AutoMirrored.Filled.ScreenShare,
                        label = if (isScreenSharing) stringResource(R.string.call_action_stop_screen_share) else stringResource(R.string.call_action_start_screen_share),
                        active = isScreenSharing,
                        onClick = {
                        if (isScreenSharing) {
                                viewModel.stopScreenShare()
                        } else {
                                screenShareLauncher.launch(
                                    projectionManager.createScreenCaptureIntent()
                                )
                            }
                        }
                    )
                    groupCallLink?.let { callLink ->
                        SmallCallToggle(
                            icon = Icons.Default.Share,
                            label = stringResource(R.string.call_action_share_link),
                            active = false,
                            onClick = {
                                val shareIntent = Intent(Intent.ACTION_SEND).apply {
                                    type = "text/plain"
                                    putExtra(Intent.EXTRA_TEXT, callLink)
                                }
                                context.startActivity(
                                    Intent.createChooser(
                                        shareIntent,
                                        context.getString(R.string.call_share_link_chooser_title),
                                    )
                                )
                            }
                        )
                    }
                    // Minimize to PiP
                    SmallCallToggle(
                        icon = Icons.Default.FullscreenExit,
                        label = stringResource(R.string.call_action_minimize),
                        active = false,
                        onClick = {
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                                activity?.enterPictureInPictureMode(
                                    PictureInPictureParams.Builder()
                                        .setAspectRatio(Rational(16, 9))
                                        .build()
                                )
                            }
                        }
                    )
                }
                // Row 2: end call
                CallActionButton(
                    icon = Icons.Default.CallEnd,
                    tint = MaterialTheme.colorScheme.error,
                    label = stringResource(R.string.call_action_hangup),
                    onClick = onHangup
                )
            } // end Column
            } // end AnimatedVisibility
        }
    } else {
        // ── Audio call layout (unchanged) ─────────────────────────────────
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(24.dp),
            modifier = Modifier.padding(32.dp)
        ) {
            Icon(
                imageVector = Icons.Default.Person,
                contentDescription = null,
                modifier = Modifier.size(96.dp),
                tint = MaterialTheme.colorScheme.primary
            )
            Text(
                text = info.displayName.ifEmpty { info.peerIdB64.take(8) + "…" },
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.Bold
            )
            Text(
                text = when (info.state) {
                    CallState.Initiating -> stringResource(R.string.call_state_initiating)
                    CallState.Connecting -> stringResource(R.string.call_state_connecting)
                    CallState.Ringing    -> stringResource(R.string.call_state_ringing_short)
                    CallState.Reconnecting -> "Переподключение…"
                    else         -> formatElapsed(elapsed)
                },
                style = MaterialTheme.typography.headlineMedium,
                fontWeight = FontWeight.Light,
                color = if (info.state == CallState.Reconnecting) Color(0xFFFFB300) else MaterialTheme.colorScheme.onSurfaceVariant
            )
            CallRouteBadgeAndToggle(
                routeText = routeBadgeText,
                status = primaryStatus,
                darkOverlay = false,
                onGrantSession = { if (primaryPeerId.isNotBlank()) viewModel.grantEphemeralDirectP2p(primaryPeerId) },
                onRevokeSession = { if (primaryPeerId.isNotBlank()) viewModel.revokeEphemeralDirectP2p(primaryPeerId) },
            )
            GroupCallParticipantStrip(
                participants = remoteParticipants,
                currentPeerId = info.peerIdB64,
                currentDisplayName = info.displayName,
                selectedPeerId = selectedRemotePeerId,
                peerRoutes = peerRoutes,
                usesThirdPartyTurn = turnSettings.usesThirdPartyTurn,
                onSelected = { selectedRemotePeerId = it },
            )
            Spacer(Modifier.height(8.dp))
            Row(
                horizontalArrangement = Arrangement.spacedBy(24.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                SmallCallToggle(
                    icon = if (isMuted) Icons.Default.MicOff else Icons.Default.Mic,
                    label = if (isMuted) stringResource(R.string.call_action_unmute_short) else stringResource(R.string.call_action_mute_mic),
                    active = isMuted,
                    onClick = { isMuted = !isMuted; onMuteChanged(isMuted) }
                )
                CallActionButton(
                    icon = Icons.Default.CallEnd,
                    tint = MaterialTheme.colorScheme.error,
                    label = stringResource(R.string.call_action_hangup),
                    onClick = onHangup
                )
                val audioIcon = when (audioOutputRoute) {
                    WebRTCBridge.AudioOutputRoute.BLUETOOTH -> Icons.Default.BluetoothAudio
                    WebRTCBridge.AudioOutputRoute.SPEAKER -> Icons.AutoMirrored.Filled.VolumeUp
                    WebRTCBridge.AudioOutputRoute.EARPIECE -> Icons.AutoMirrored.Filled.VolumeDown
                }
                val audioLabel = when (audioOutputRoute) {
                    WebRTCBridge.AudioOutputRoute.BLUETOOTH -> "Bluetooth"
                    WebRTCBridge.AudioOutputRoute.SPEAKER -> stringResource(R.string.call_action_speakerphone_on)
                    WebRTCBridge.AudioOutputRoute.EARPIECE -> if (WebRTCBridge.AudioOutputRoute.BLUETOOTH in availableAudioRoutes) {
                        "Наушник"
                    } else {
                        stringResource(R.string.call_action_speakerphone_off)
                    }
                }
                SmallCallToggle(
                    icon = audioIcon,
                    label = audioLabel,
                    active = audioOutputRoute != WebRTCBridge.AudioOutputRoute.EARPIECE,
                    onClick = { viewModel.cycleAudioOutputRoute() }
                )
                groupCallLink?.let { callLink ->
                    SmallCallToggle(
                        icon = Icons.Default.Share,
                        label = stringResource(R.string.call_action_share_link),
                        active = false,
                        onClick = {
                            val shareIntent = Intent(Intent.ACTION_SEND).apply {
                                type = "text/plain"
                                putExtra(Intent.EXTRA_TEXT, callLink)
                            }
                            context.startActivity(
                                Intent.createChooser(
                                    shareIntent,
                                    context.getString(R.string.call_share_link_chooser_title),
                                )
                            )
                        }
                    )
                }
            }
        }
    }
}

@Composable
private fun CallRouteBadgeAndToggle(
    routeText: String,
    status: com.ada.messenger.core.DirectP2pStatus?,
    darkOverlay: Boolean,
    onGrantSession: () -> Unit,
    onRevokeSession: () -> Unit,
) {
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
        modifier = Modifier.padding(top = 6.dp),
    ) {
        Surface(
            shape = RoundedCornerShape(999.dp),
            color = if (darkOverlay) Color.Black.copy(alpha = 0.55f)
            else MaterialTheme.colorScheme.secondaryContainer,
        ) {
            Text(
                text = routeText,
                style = MaterialTheme.typography.labelMedium,
                fontWeight = FontWeight.SemiBold,
                color = if (darkOverlay) Color.White else MaterialTheme.colorScheme.onSecondaryContainer,
                modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
            )
        }
        if (status != null && status.blockedReason == null) {
            when {
                status.active -> {
                    TextButton(onClick = onRevokeSession) {
                        Text(
                            text = "🛡️ Вернуть через реле",
                            color = if (darkOverlay) Color.White else MaterialTheme.colorScheme.primary,
                            style = MaterialTheme.typography.labelMedium,
                        )
                    }
                }
                status.policy == "ask_per_session" && !status.localConsented -> {
                    OutlinedButton(onClick = onGrantSession) {
                        Text(
                            text = if (status.remoteRequested) "⚡ Принять прямой P2P на этот звонок"
                            else "⚡ Разрешить P2P на этот звонок",
                            color = if (darkOverlay) Color.White else MaterialTheme.colorScheme.primary,
                            style = MaterialTheme.typography.labelMedium,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun GroupCallParticipantStrip(
    participants: List<String>,
    currentPeerId: String,
    currentDisplayName: String,
    selectedPeerId: String?,
    peerRoutes: Map<String, com.ada.messenger.core.DirectP2pStatus> = emptyMap(),
    usesThirdPartyTurn: Boolean = false,
    onSelected: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (participants.size < 2) return

    LazyRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        contentPadding = PaddingValues(horizontal = 16.dp),
        modifier = modifier.fillMaxWidth(),
    ) {
        items(participants, key = { it }) { peerId ->
            val peerIcon = when {
                peerRoutes[peerId]?.route == "direct_p2p" -> "⚡ "
                usesThirdPartyTurn -> "🌐 "
                else -> "🛡️ "
            }
            FilterChip(
                selected = peerId == selectedPeerId,
                onClick = { onSelected(peerId) },
                label = {
                    Text(
                        text = peerIcon + when {
                            peerId == currentPeerId && currentDisplayName.isNotBlank() -> currentDisplayName
                            else -> peerId.take(8) + "…"
                        },
                        maxLines = 1,
                    )
                },
                leadingIcon = if (peerId == selectedPeerId) {
                    { Icon(Icons.Default.Person, contentDescription = null) }
                } else {
                    null
                },
            )
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Reusable components
// ─────────────────────────────────────────────────────────────────────────────

@Composable
private fun CallActionButton(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    tint: Color,
    label: String,
    onClick: () -> Unit,
) {
    // V-36: Haptic feedback on call actions
    val haptic = LocalHapticFeedback.current
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        FilledIconButton(
            onClick = {
                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                onClick()
            },
            modifier = Modifier.size(72.dp),
            colors = IconButtonDefaults.filledIconButtonColors(containerColor = tint)
        ) {
            Icon(icon, contentDescription = label, modifier = Modifier.size(36.dp), tint = Color.White)
        }
        Spacer(Modifier.height(4.dp))
        Text(label, style = MaterialTheme.typography.labelSmall)
    }
}

@Composable
private fun SmallCallToggle(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    active: Boolean,
    onClick: () -> Unit,
) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        FilledTonalIconButton(
            onClick = onClick,
            modifier = Modifier.size(56.dp),
            colors = IconButtonDefaults.filledTonalIconButtonColors(
                containerColor = if (active) MaterialTheme.colorScheme.primaryContainer
                                 else MaterialTheme.colorScheme.surfaceVariant
            )
        ) {
            Icon(icon, contentDescription = label, modifier = Modifier.size(28.dp))
        }
        Spacer(Modifier.height(4.dp))
        Text(label, style = MaterialTheme.typography.labelSmall)
    }
}

private fun formatElapsed(seconds: Long): String {
    val m = seconds / 60
    val s = seconds % 60
    return "%02d:%02d".format(m, s)
}

// ─────────────────────────────────────────────────────────────────────────────
// Call history list
// ─────────────────────────────────────────────────────────────────────────────

@Composable
private fun CallHistoryScreen(
    history: List<CallLogEntry>,
    onBack: () -> Unit,
) {
    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(MaterialTheme.colorScheme.background)
    ) {
        // Top bar
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            IconButton(onClick = onBack) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = null)
            }
            Text(
                text = "Звонки",
                style = MaterialTheme.typography.titleLarge,
                modifier = Modifier.padding(start = 4.dp),
            )
        }
        HorizontalDivider()

        if (history.isEmpty()) {
            Box(
                modifier = Modifier.fillMaxSize(),
                contentAlignment = Alignment.Center,
            ) {
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Icon(
                        Icons.Default.Call,
                        contentDescription = null,
                        modifier = Modifier.size(64.dp),
                        tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.4f),
                    )
                    Spacer(Modifier.height(16.dp))
                    Text(
                        text = "История звонков пуста",
                        style = MaterialTheme.typography.bodyLarge,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        } else {
            LazyColumn(modifier = Modifier.fillMaxSize()) {
                items(history, key = { it.callId }) { entry ->
                    CallHistoryRow(entry)
                    HorizontalDivider(modifier = Modifier.padding(start = 72.dp))
                }
            }
        }
    }
}

@Composable
private fun CallHistoryRow(entry: CallLogEntry) {
    val isOutgoing = entry.direction == "outgoing"
    val isProblem  = entry.reason in setOf("missed", "failed", "unavailable", "timeout", "busy") ||
        (entry.reason == "rejected" && !isOutgoing)

    val arrowIcon = if (isOutgoing) Icons.AutoMirrored.Filled.CallMade else Icons.AutoMirrored.Filled.CallReceived
    val iconTint  = when {
        isProblem  -> MaterialTheme.colorScheme.error
        isOutgoing -> MaterialTheme.colorScheme.primary
        else       -> MaterialTheme.colorScheme.secondary
    }

    val dateLabel = remember(entry.endedAt) {
        val sdf = SimpleDateFormat("dd MMM, HH:mm", Locale.getDefault())
        sdf.format(Date(entry.endedAt * 1000L))
    }

    val durationLabel = if (entry.durationSecs > 0) formatElapsed(entry.durationSecs) else ""
    val typeLabel     = if (entry.hasVideo) "Видео" else "Аудио"
    val reasonSuffix  = when (entry.reason) {
        "missed" -> "пропущен"
        "timeout" -> "нет ответа"
        "rejected" -> "отклонён"
        "busy" -> "занято"
        "unavailable" -> "недоступен"
        "failed" -> "сбой"
        else -> ""
    }
    val subtitleText = listOf(typeLabel, durationLabel, reasonSuffix).filter { it.isNotBlank() }.joinToString(" · ")

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // Direction icon
        Icon(
            arrowIcon,
            contentDescription = null,
            tint = iconTint,
            modifier = Modifier.size(24.dp),
        )
        Spacer(Modifier.width(16.dp))

        // Name + subtitle
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = entry.displayName.ifBlank { entry.peerIdB64.take(10) },
                style = MaterialTheme.typography.bodyLarge,
                fontWeight = FontWeight.Medium,
                color = if (isProblem) MaterialTheme.colorScheme.error
                        else MaterialTheme.colorScheme.onSurface,
            )
            Text(
                text = subtitleText,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }

        // Date
        Text(
            text = dateLabel,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** Embeddable call-history list for the Calls tab in MainScreen (no top bar). */
@Composable
internal fun CallsTabContent(
    history: List<CallLogEntry>,
    modifier: Modifier = Modifier,
) {
    val ada = MaterialTheme.adaColors
    if (history.isEmpty()) {
        Box(
            modifier = modifier
                .fillMaxSize()
                .padding(horizontal = 32.dp),
            contentAlignment = Alignment.Center,
        ) {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Surface(
                    shape = RoundedCornerShape(20.dp),
                    color = ada.cardSurface,
                    border = BorderStroke(1.dp, ada.hairline),
                    modifier = Modifier.size(68.dp),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.Outlined.Call,
                            contentDescription = null,
                            modifier = Modifier.size(28.dp),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    }
                }
                Spacer(Modifier.height(4.dp))
                Text(
                    text = "История звонков пуста",
                    style = MaterialTheme.typography.titleMedium,
                    color = MaterialTheme.colorScheme.onBackground,
                )
            }
        }
    } else {
        LazyColumn(modifier = modifier.fillMaxSize()) {
            items(history, key = { it.callId }) { entry ->
                CallHistoryRow(entry)
                HorizontalDivider(
                    modifier = Modifier.padding(start = 76.dp, end = 16.dp),
                    thickness = 0.5.dp,
                    color = ada.hairline,
                )
            }
        }
    }
}
