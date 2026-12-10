package com.ada.messenger.desktop.model

import com.ada.messenger.desktop.ui.theme.ThemeMode

enum class DesktopAuthMode {
    Register,
    PatternLogin,
    PinLogin,
    /** Desktop is displaying a QR for the phone to scan — waiting for snapshot. */
    WifiLinkWaiting,
    /** Snapshot received; user must set a pattern to protect the desktop database. */
    SnapshotPatternSetup,
}

data class DesktopConversationItem(
    val id: String,
    val displayName: String,
    val lastMessage: String,
    val lastActivityMs: Long,
    val unreadCount: Int,
) {
    val isDirect: Boolean get() = id.startsWith("d:")
    val isGroup: Boolean get() = id.startsWith("g:")
}

data class DesktopChatMessage(
    val id: String,
    val sender: String,
    val senderName: String,
    val text: String,
    val timestampMs: Long,
    val isMine: Boolean,
    val status: String,
    val kind: String,
    val mimeType: String = "",
    val fileId: String = "",
    val fileSize: Long = 0L,
    val replyToId: String? = null,
    val replyToText: String? = null,
    val reactions: Map<String, Int> = emptyMap(),
    val myReactions: Set<String> = emptySet(),
    val isEdited: Boolean = false,
)

data class DesktopGroupMember(
    val peerId: String,
    val displayName: String,
    val role: String,
)

data class DesktopGroupInfo(
    val id: String,
    val name: String,
    val description: String,
    val memberCount: Int,
    val topic: String,
    val createdAt: Long,
    val createdBy: String,
    val members: List<DesktopGroupMember>,
)

data class DesktopTurnBundleConfig(
    val url: String,
    val username: String = "",
    val credential: String = "",
)

data class DesktopNodeRelayBundle(
    val version: Int = 1,
    val label: String = "",
    val bridges: List<String> = emptyList(),
    val derpRelays: List<String> = emptyList(),
    val useDefaultN0: Boolean? = null,
    val turn: DesktopTurnBundleConfig? = null,
    val manifestUrl: String? = null,
    val manifestKeyHex: String? = null,
) {
    val totalItems: Int
        get() = bridges.size +
            derpRelays.size +
            (if (turn != null) 1 else 0) +
            (if (!manifestUrl.isNullOrBlank()) 1 else 0) +
            (if (!manifestKeyHex.isNullOrBlank()) 1 else 0)

    fun isEmpty(): Boolean = totalItems == 0
}

data class DesktopNodeProbeResult(
    val ok: Boolean,
    val rttMs: Long,
    val stage: String,
    val diagnostic: String,
)

data class DesktopCallLogEntry(
    val callId: String,
    val peerId: String,
    val displayName: String,
    val direction: String,
    val hasVideo: Boolean,
    val durationSecs: Long,
    val startedAtMs: Long,
    val endedAtMs: Long,
    val reason: String,
)

data class DesktopCallAvailability(
    val available: Boolean,
    val reason: String?,
    val detail: String,
    val relayOnly: Boolean,
    val bridgeListenerConnected: Boolean,
)

data class DesktopActiveCall(
    val callId: String,
    val peerId: String,
    val displayName: String,
    val hasVideo: Boolean,
    val isOutgoing: Boolean,
    val state: String,
    val groupId: String? = null,
    val callSessionId: String? = null,
    val participants: List<String> = emptyList(),
    val mediaRoute: String = "relay",
)

data class DesktopIncomingCall(
    val callId: String,
    val peerId: String,
    val displayName: String,
    val hasVideo: Boolean,
    val offerSdp: String = "",
    val groupId: String? = null,
    val callSessionId: String? = null,
    val participants: List<String> = emptyList(),
    val mediaRoute: String = "relay",
)

data class DesktopBridgeNode(
    val address: String,
    val protocol: String,
    val reachable: Boolean,
)

data class DesktopBridgeCapabilities(
    val bridgeLiveDelivery: Boolean,
    val mailboxDelivery: Boolean,
    val realtimeCalls: Boolean,
    val largeAttachments: Boolean,
    val maxAttachmentBytes: Long,
)

data class DesktopBridgeStatus(
    val mode: String,
    val connectionProfile: String,
    val bridges: List<DesktopBridgeNode>,
    val hasWorking: Boolean,
    val relayOnly: Boolean,
    val irohReady: Boolean,
    val transportStack: String,
    val routeGranularity: String,
    val relayOnlyScope: String,
    val bridgeListenerConnected: Boolean,
    val bridgeListenerRoute: String?,
    val bridgeMailboxDepth: Int,
    val manifestSource: String?,
    val lastRoute: String?,
    val capabilities: DesktopBridgeCapabilities,
)

data class DesktopSessionUiState(
    val authMode: DesktopAuthMode = DesktopAuthMode.Register,
    val initialized: Boolean = false,
    val patternLoading: Boolean = false,
    val patternError: String? = null,
    val pinEnabled: Boolean = false,
    val themeMode: ThemeMode = ThemeMode.SYSTEM,
    val storedDisplayName: String? = null,
    val displayName: String? = null,
    val peerId: String? = null,
    val dataDirPath: String = "",
    val logFilePath: String = "",
    val customBootstrapUrl: String = "",
    val customBootstrapPublicKey: String = "",
    val identityExportJson: String? = null,
    val conversations: List<DesktopConversationItem> = emptyList(),
    val activeConversationId: String? = null,
    val messages: List<DesktopChatMessage> = emptyList(),
    val contactCardJson: String? = null,
    val contactShareLink: String? = null,
    val bridgeStatus: DesktopBridgeStatus? = null,
    val censorshipLevel: String = "None",
    val runtimeMetricsJson: String = "{}",
    val callHistory: List<DesktopCallLogEntry> = emptyList(),
    val callAvailability: DesktopCallAvailability? = null,
    val activeCalls: List<DesktopActiveCall> = emptyList(),
    val incomingCall: DesktopIncomingCall? = null,
    val draft: String = "",
    val sendError: String? = null,
    val actionMessage: String? = null,
    val actionMessageIsError: Boolean = false,
    val downloadableFileIds: Set<String> = emptySet(),
    // ── Wi-Fi link (phone → desktop sync) ────────────────────────────────
    /** URL to display as QR code on the desktop for the phone to scan. */
    val wifiLinkUrl: String? = null,
    /** True while the Wi-Fi link server is running and waiting for a connection. */
    val wifiLinkActive: Boolean = false,
    // ── Off-Grid P2P Radio Mesh (LAN Multicast, opt-in & disabled on relayOnly) ──
    val p2pRadioEnabled: Boolean = false,
    val p2pRadioActive: Boolean = false,
    val p2pRadioPeersCount: Int = 0,
    // ── Anti-Deanon IP Shield v2 & Custom DERP/TURN ──────────────────────
    val customRelays: List<String> = emptyList(),
    val useDefaultN0Relays: Boolean = true,
    val allowPublicTurnFallback: Boolean = false,
    val customTurnUrl: String = "",
    val customTurnUsername: String = "",
    val customTurnCredential: String = "",
    val activePeerDirectP2pPolicy: String = "never",
    val activePeerVerified: Boolean = false,
    // ── Stage 3: Contact Security, Safety Numbers & Honest PQ Status ─────
    val activePeerSecurity: DesktopContactSecurityInfo? = null,
    val activePeerIsPostQuantum: Boolean = false,
    val verifiedContacts: Set<String> = emptySet(),
    val keyChangedPeers: Set<String> = emptySet(),
    // ── Multi-Publisher Manifest Trust (Step 1.2) ────────────────────────
    val trustedManifestPublishers: List<DesktopTrustedManifestPublisher> = emptyList(),
    val pendingManifestConfirmation: DesktopPendingManifestConfirmation? = null,
    // ── Stage 2: PIN v2, Plausible Deniability, Windows OS Hardening & Sync ──
    val isCleanMode: Boolean = false,
    val pinAlphanumeric: Boolean = false,
    val pinSessionOnly: Boolean = false,
    val cleanPinEnabled: Boolean = false,
    val killPinEnabled: Boolean = false,
    val pinAnchorBackend: String = "none",
    val pinLockoutRemainingSec: Long = 0L,
    val pinWasCryptoShredded: Boolean = false,
    val allowScreenshots: Boolean = false,
    val lockOnMinimize: Boolean = true,
    val syncServerPort: Int = 47821,
    val patternRecheckIntervalDays: Int = 7,
    val wipeOnMaxPinFailures: Boolean = false,
    // ── Stage 5: Desktop UX Parity, Tray, Notifications & Self-Hosted Nodes Wizard ──
    val minimizeToTrayOnClose: Boolean = true,
    val hideNotificationPreview: Boolean = true,
    val activeGroupInfo: DesktopGroupInfo? = null,
    val searchResults: List<DesktopConversationItem>? = null,
    val replyToMessage: DesktopChatMessage? = null,
    val editingMessage: DesktopChatMessage? = null,
    val activePeerTyping: Boolean = false,
    val pendingNodeBundle: DesktopNodeRelayBundle? = null,
    val lastNodeProbeResult: DesktopNodeProbeResult? = null,
    val nodeProbeInProgress: Boolean = false,
    val exportedNodeBundleUri: String? = null,
)

data class DesktopTrustedManifestPublisher(
    val keyHex: String,
    val fingerprint: String,
    val source: String,
    val canRevoke: Boolean = true,
)

data class DesktopPendingManifestConfirmation(
    val sourceLabel: String,
    val manifestUrl: String? = null,
    val manifestJson: String? = null,
    val trustedPublicKeyHex: String? = null,
    val keyFingerprint: String? = null,
    val isNewPublisherKey: Boolean = false,
    val previewBridges: List<String> = emptyList(),
    val previewSummary: String? = null,
    val persistBootstrap: Boolean = false,
)

data class DesktopPendingKeyChange(
    val identityKeyHex: String,
    val ikAuthenticated: Boolean,
    val displayName: String,
    val safetyNumber: String = "",
    val safetyNumberFormatted: String = "",
)

data class DesktopContactSecurityInfo(
    val peerId: String,
    val displayName: String,
    val safetyNumber: String,
    val safetyNumberGroups: List<String>,
    val safetyNumberFormatted: String,
    val identityKeyHex: String,
    val ikAuthenticated: Boolean,
    val isPostQuantum: Boolean,
    val pinned: Boolean,
    val verified: Boolean,
    val verifiedAtMs: Long?,
    val verifiedSafetyNumber: String?,
    val keyChanged: Boolean,
    val pending: DesktopPendingKeyChange?,
    val directP2pPolicy: String = "never",
)