package com.ada.messenger.desktop.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.automirrored.filled.ExitToApp
import androidx.compose.material.icons.automirrored.filled.Reply
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Call
import androidx.compose.material.icons.filled.ChatBubble
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.FolderOpen
import androidx.compose.material.icons.filled.Group
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.NetworkCheck
import androidx.compose.material.icons.filled.PersonAdd
import androidx.compose.material.icons.filled.PersonRemove
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.QrCode
import androidx.compose.material.icons.filled.QrCode2
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Security
import androidx.compose.material.icons.filled.VerifiedUser
import androidx.compose.material.icons.filled.Videocam
import androidx.compose.material.icons.filled.Warning
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isCtrlPressed
import androidx.compose.ui.input.key.isMetaPressed
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.material.icons.outlined.Call
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.DarkMode
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material.icons.outlined.LightMode
import androidx.compose.material.icons.outlined.Link
import androidx.compose.material.icons.outlined.Palette
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Checkbox
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.desktop.model.DesktopActiveCall
import com.ada.messenger.desktop.model.DesktopBridgeStatus
import com.ada.messenger.desktop.model.DesktopChatMessage
import com.ada.messenger.desktop.model.DesktopCallLogEntry
import com.ada.messenger.desktop.model.DesktopContactSecurityInfo
import com.ada.messenger.desktop.model.DesktopConversationItem
import com.ada.messenger.desktop.model.DesktopIncomingCall
import com.ada.messenger.desktop.model.DesktopSessionUiState
import com.ada.messenger.desktop.ui.components.ConnectionStatusBar
import com.ada.messenger.desktop.ui.components.DesktopQrCode
import com.ada.messenger.desktop.ui.components.InitialsAvatar
import com.ada.messenger.desktop.ui.components.TypingIndicator
import com.ada.messenger.desktop.ui.theme.LocalDesktopColors
import com.ada.messenger.desktop.ui.theme.ThemeMode
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private enum class DesktopWorkspaceSection {
    Chats,
    Calls,
    Settings,
}

private enum class DesktopUtilityDialog {
    AddContact,
    MyQr,
    Bridge,
    CreateGroup,
}

private enum class PinDialogMode {
    Set,
    Change,
    Disable,
}

@Composable
fun DesktopWorkspaceScreen(
    state: DesktopSessionUiState,
    onOpenConversation: (String) -> Unit,
    onImportContact: (String) -> Boolean,
    onImportContactFromFile: () -> Unit,
    onImportContactFromQrImage: () -> Unit,
    onImportBridgeManifest: (String, String?, String) -> Boolean,
    onPickBridgeManifestFile: (String?) -> Unit,
    onPickBridgeManifestQrImage: (String?) -> Unit,
    onImportCustomBridgeBootstrap: (String, String) -> Boolean,
    onAddBridge: (String) -> Unit,
    onSetBridgeMode: (String) -> Unit,
    onDetectCensorship: () -> Unit,
    onSetConnectionProfile: (String) -> Unit,
    onSetRelayOnly: (Boolean) -> Unit,
    onAddRelayNode: (String) -> Unit,
    onSetThemeMode: (ThemeMode) -> Unit,
    onSetPin: suspend (String) -> String?,
    onChangePin: suspend (String, String) -> String?,
    onDisablePin: suspend (String) -> String?,
    onRequestIdentityExportPreview: () -> Unit,
    onClearIdentityExportPreview: () -> Unit,
    onExportIdentityToFile: () -> Unit,
    onOpenDataDirectory: () -> Unit,
    onOpenLogFile: () -> Unit,
    onRefreshWorkspace: () -> Unit,
    onDraftChange: (String) -> Unit,
    onSendDraft: () -> Unit,
    onRenameContact: (String, String) -> Unit,
    onDeleteMessage: (String) -> Unit,
    onDeleteMessageForEveryone: (String) -> Unit,
    onStartAudioCall: () -> Unit,
    onStartVideoCall: () -> Unit,
    onLogout: () -> Unit,
    onAnswerIncomingCall: () -> Unit,
    onDeclineIncomingCall: () -> Unit,
    onHangupActiveCall: (String, String) -> Unit,
    onHangupGroupCall: (String) -> Unit,
    onSendAttachment: () -> Unit,
    onSaveFile: (DesktopChatMessage) -> Unit,
    onClearSendError: () -> Unit,
    onClearActionMessage: () -> Unit,
    onCreateGroup: (String) -> Boolean = { false },
    onRemoveRelayNode: (String) -> Unit = {},
    onSetUseDefaultRelays: (Boolean) -> Unit = {},
    onSaveTurnSettings: (Boolean, String, String, String) -> Unit = { _, _, _, _ -> },
    onSetPeerDirectP2pPolicy: (String, String) -> Unit = { _, _ -> },
    onMarkContactVerified: (String) -> Unit = {},
    onClearContactVerified: (String) -> Unit = {},
    onAcceptContactKeyChange: (String) -> Unit = {},
    onRejectContactKeyChange: (String) -> Unit = {},
    onVerifySafetyNumberFromQrImage: suspend (String) -> String? = { null },
    onAddTrustedManifestPublisher: (String) -> Unit = {},
    onRemoveTrustedManifestPublisher: (String) -> Unit = {},
    onConfirmPendingManifestImport: () -> Unit = {},
    onDismissPendingManifestImport: () -> Unit = {},
    onSetPinBundle: suspend (String, String?, String?, Boolean, Boolean) -> String? = { p, _, _, _, _ -> onSetPin(p) },
    onChangePinBundle: suspend (String, String, String?, String?, Boolean, Boolean) -> String? = { c, n, _, _, _, _ -> onChangePin(c, n) },
    onExportRecoveryBundle: suspend (String) -> String? = { "Недоступно" },
    onSetAllowScreenshots: (Boolean) -> Unit = {},
    onSetLockOnMinimize: (Boolean) -> Unit = {},
    onSetSyncServerPort: (Int) -> Unit = {},
    onSetWipeOnMaxPinFailures: (Boolean) -> Unit = {},
    onSetPatternRecheckDays: (Int) -> Unit = {},
    onSetP2pRadioEnabled: (Boolean) -> Unit = {},
    onStartReply: (DesktopChatMessage) -> Unit = {},
    onStartEdit: (DesktopChatMessage) -> Unit = {},
    onCancelReplyOrEdit: () -> Unit = {},
    onSendReaction: (String, String) -> Unit = { _, _ -> },
    onSearchConversations: (String) -> Unit = {},
    onInviteToGroup: (String, String) -> Unit = { _, _ -> },
    onRemoveGroupMember: (String, String) -> Unit = { _, _ -> },
    onLeaveGroup: (String) -> Unit = {},
    onSetMinimizeToTrayOnClose: (Boolean) -> Unit = {},
    onSetHideNotificationPreview: (Boolean) -> Unit = {},
    onProbeSmartNodeInput: (String) -> Unit = {},
    onClearNodeProbeResult: () -> Unit = {},
    onSmartAddNodeInput: (String) -> Boolean = { false },
    onPickSmartNodeQrImage: () -> Unit = {},
    onApplyPendingNodeBundle: (Boolean, Boolean, Boolean, Boolean) -> Unit = { _, _, _, _ -> },
    onDismissPendingNodeBundle: () -> Unit = {},
    onExportNodeBundleUri: (String, Boolean) -> String = { _, _ -> "" },
) {
    LaunchedEffect(state.actionMessage) {
        if (!state.actionMessage.isNullOrBlank()) {
            delay(4000)
            onClearActionMessage()
        }
    }

    var selectedSection by remember { mutableStateOf(DesktopWorkspaceSection.Chats) }
    var searchQuery by remember { mutableStateOf("") }
    var utilityDialog by remember { mutableStateOf<DesktopUtilityDialog?>(null) }
    var showContactSecurityDialog by remember { mutableStateOf(false) }
    val searchFocusRequester = remember { FocusRequester() }

    LaunchedEffect(state.activeConversationId) {
        if (state.activeConversationId?.startsWith("d:") != true) {
            showContactSecurityDialog = false
        }
    }

    LaunchedEffect(state.incomingCall?.callId) {
        if (state.incomingCall != null) {
            selectedSection = DesktopWorkspaceSection.Calls
        }
    }

    BoxWithConstraints(
        modifier = Modifier
            .fillMaxSize()
            .onPreviewKeyEvent { event ->
                if (event.type == KeyEventType.KeyDown) {
                    when {
                        (event.isCtrlPressed || event.isMetaPressed) && event.key == Key.K -> {
                            selectedSection = DesktopWorkspaceSection.Chats
                            searchFocusRequester.requestFocus()
                            true
                        }
                        (event.isCtrlPressed || event.isMetaPressed) && event.isShiftPressed && event.key == Key.A -> {
                            onSendAttachment()
                            true
                        }
                        event.key == Key.Escape -> {
                            if (searchQuery.isNotEmpty()) {
                                searchQuery = ""
                                true
                            } else if (showContactSecurityDialog) {
                                showContactSecurityDialog = false
                                true
                            } else if (utilityDialog != null) {
                                utilityDialog = null
                                true
                            } else {
                                false
                            }
                        }
                        else -> false
                    }
                } else {
                    false
                }
            },
    ) {
        val splitLayout = maxWidth >= 980.dp
        val threePanelLayout = maxWidth >= 1280.dp

        LaunchedEffect(searchQuery) {
            if (searchQuery.isNotBlank()) {
                delay(150)
            }
            onSearchConversations(searchQuery)
        }

        val activeConversation = remember(state.conversations, state.activeConversationId) {
            state.conversations.firstOrNull { it.id == state.activeConversationId }
        }
        val filteredConversations = remember(state.conversations, state.searchResults, searchQuery) {
            val needle = searchQuery.trim()
            if (needle.isBlank()) {
                state.conversations
            } else {
                val localMatches = state.conversations.filter { conversation ->
                    conversation.displayName.contains(needle, ignoreCase = true) ||
                        conversation.lastMessage.contains(needle, ignoreCase = true)
                }
                val ftsMatches = state.searchResults.orEmpty()
                (ftsMatches + localMatches).distinctBy { it.id }
            }
        }
        val unreadTotal = remember(state.conversations) { state.conversations.sumOf { it.unreadCount } }

        Row(modifier = Modifier.fillMaxSize()) {
            DesktopNavRail(
                selectedSection = selectedSection,
                unreadTotal = unreadTotal,
                onSelectSection = { selectedSection = it },
                onOpenUtility = { utilityDialog = it },
                displayName = state.displayName,
            )
            HorizontalDivider(modifier = Modifier.fillMaxHeight().width(1.dp))

            Box(modifier = Modifier.weight(1f).fillMaxHeight()) {
                when (selectedSection) {
                    DesktopWorkspaceSection.Chats -> ChatWorkspaceSection(
                        state = state,
                        splitLayout = splitLayout,
                        threePanelLayout = threePanelLayout,
                        conversations = filteredConversations,
                        searchQuery = searchQuery,
                        onSearchQueryChange = { searchQuery = it },
                        activeConversation = activeConversation,
                        onOpenConversation = onOpenConversation,
                        onDraftChange = onDraftChange,
                        onSendDraft = onSendDraft,
                        onRenameContact = onRenameContact,
                        onDeleteMessage = onDeleteMessage,
                        onDeleteMessageForEveryone = onDeleteMessageForEveryone,
                        onStartAudioCall = onStartAudioCall,
                        onStartVideoCall = onStartVideoCall,
                        onSendAttachment = onSendAttachment,
                        onSaveFile = onSaveFile,
                        onClearSendError = onClearSendError,
                        onOpenUtility = { utilityDialog = it },
                        searchFocusRequester = searchFocusRequester,
                        onSetPeerDirectP2pPolicy = onSetPeerDirectP2pPolicy,
                        onOpenContactSecurity = { showContactSecurityDialog = true },
                        onAcceptContactKeyChange = onAcceptContactKeyChange,
                        onRejectContactKeyChange = onRejectContactKeyChange,
                        onStartReply = onStartReply,
                        onStartEdit = onStartEdit,
                        onCancelReplyOrEdit = onCancelReplyOrEdit,
                        onSendReaction = onSendReaction,
                        onInviteToGroup = onInviteToGroup,
                        onRemoveGroupMember = onRemoveGroupMember,
                        onLeaveGroup = onLeaveGroup,
                    )

                    DesktopWorkspaceSection.Calls -> CallsPane(
                        state = state,
                        onRefreshWorkspace = onRefreshWorkspace,
                        onOpenUtility = { utilityDialog = it },
                        onAnswerIncomingCall = onAnswerIncomingCall,
                        onDeclineIncomingCall = onDeclineIncomingCall,
                        onHangupActiveCall = onHangupActiveCall,
                        onHangupGroupCall = onHangupGroupCall,
                    )
                    DesktopWorkspaceSection.Settings -> SettingsPane(
                        state = state,
                        onSelectChats = { selectedSection = DesktopWorkspaceSection.Chats },
                        onOpenUtility = { utilityDialog = it },
                        onSetThemeMode = onSetThemeMode,
                        onRequestIdentityExportPreview = onRequestIdentityExportPreview,
                        onClearIdentityExportPreview = onClearIdentityExportPreview,
                        onExportIdentityToFile = onExportIdentityToFile,
                        onSetConnectionProfile = onSetConnectionProfile,
                        onSetRelayOnly = onSetRelayOnly,
                        onOpenDataDirectory = onOpenDataDirectory,
                        onOpenLogFile = onOpenLogFile,
                        onRefreshWorkspace = onRefreshWorkspace,
                        onSetPin = onSetPin,
                        onSetPinBundle = onSetPinBundle,
                        onChangePin = onChangePin,
                        onChangePinBundle = onChangePinBundle,
                        onDisablePin = onDisablePin,
                        onExportRecoveryBundle = onExportRecoveryBundle,
                        onSetAllowScreenshots = onSetAllowScreenshots,
                        onSetLockOnMinimize = onSetLockOnMinimize,
                        onSetSyncServerPort = onSetSyncServerPort,
                        onSetWipeOnMaxPinFailures = onSetWipeOnMaxPinFailures,
                        onSetPatternRecheckDays = onSetPatternRecheckDays,
                        onSetP2pRadioEnabled = onSetP2pRadioEnabled,
                        onSetMinimizeToTrayOnClose = onSetMinimizeToTrayOnClose,
                        onSetHideNotificationPreview = onSetHideNotificationPreview,
                        onLogout = onLogout,
                    )
                }
            }
        }

        UtilityDialog(
            dialog = utilityDialog,
            state = state,
            onDismiss = { utilityDialog = null },
            onImportContact = onImportContact,
            onImportContactFromFile = onImportContactFromFile,
            onImportContactFromQrImage = onImportContactFromQrImage,
            onImportBridgeManifest = onImportBridgeManifest,
            onPickBridgeManifestFile = onPickBridgeManifestFile,
            onPickBridgeManifestQrImage = onPickBridgeManifestQrImage,
            onImportCustomBridgeBootstrap = onImportCustomBridgeBootstrap,
            onAddBridge = onAddBridge,
            onSetBridgeMode = onSetBridgeMode,
            onDetectCensorship = onDetectCensorship,
            onSetConnectionProfile = onSetConnectionProfile,
            onSetRelayOnly = onSetRelayOnly,
            onAddRelayNode = onAddRelayNode,
            onRemoveRelayNode = onRemoveRelayNode,
            onSetUseDefaultRelays = onSetUseDefaultRelays,
            onSaveTurnSettings = onSaveTurnSettings,
            onAddTrustedManifestPublisher = onAddTrustedManifestPublisher,
            onRemoveTrustedManifestPublisher = onRemoveTrustedManifestPublisher,
            onRefreshWorkspace = onRefreshWorkspace,
            onCreateGroup = onCreateGroup,
            onProbeSmartNodeInput = onProbeSmartNodeInput,
            onClearNodeProbeResult = onClearNodeProbeResult,
            onSmartAddNodeInput = onSmartAddNodeInput,
            onPickSmartNodeQrImage = onPickSmartNodeQrImage,
            onExportNodeBundleUri = onExportNodeBundleUri,
        )

        state.pendingNodeBundle?.let { bundle ->
            var importBridges by remember(bundle) { mutableStateOf(bundle.bridges.isNotEmpty()) }
            var importDerp by remember(bundle) { mutableStateOf(bundle.derpRelays.isNotEmpty()) }
            var importTurn by remember(bundle) { mutableStateOf(bundle.turn != null) }
            var importManifest by remember(bundle) { mutableStateOf(!bundle.manifestUrl.isNullOrBlank() || !bundle.manifestKeyHex.isNullOrBlank()) }
            AlertDialog(
                onDismissRequest = onDismissPendingNodeBundle,
                title = { Text(bundle.label.ifBlank { "Импорт связки узлов и реле" }) },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        SupportStrip(
                            text = "⚠️ Предупреждение о доверии: оператор узлов видит сетевые метаданные (IP/время), но не содержание E2EE-сообщений. Применяйте связки только от доверенных операторов.",
                            isError = true,
                        )
                        if (bundle.bridges.isNotEmpty()) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Checkbox(checked = importBridges, onCheckedChange = { importBridges = it })
                                Column {
                                    Text("Мосты (${bundle.bridges.size})", fontWeight = FontWeight.Medium)
                                    bundle.bridges.take(4).forEach {
                                        Text(it.take(64), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            }
                        }
                        if (bundle.derpRelays.isNotEmpty()) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Checkbox(checked = importDerp, onCheckedChange = { importDerp = it })
                                Column {
                                    Text("DERP-реле (${bundle.derpRelays.size})", fontWeight = FontWeight.Medium)
                                    bundle.derpRelays.take(4).forEach {
                                        Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            }
                        }
                        if (bundle.turn != null) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Checkbox(checked = importTurn, onCheckedChange = { importTurn = it })
                                Column {
                                    Text("Свой TURN-сервер", fontWeight = FontWeight.Medium)
                                    Text(bundle.turn.url, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                        if (!bundle.manifestUrl.isNullOrBlank() || !bundle.manifestKeyHex.isNullOrBlank()) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Checkbox(checked = importManifest, onCheckedChange = { importManifest = it })
                                Column {
                                    Text("Манифест / ключ издателя", fontWeight = FontWeight.Medium)
                                    bundle.manifestUrl?.let {
                                        Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                    bundle.manifestKeyHex?.let {
                                        Text("Ключ: ${it.take(16)}…", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                    }
                                }
                            }
                        }
                    }
                },
                confirmButton = {
                    Button(
                        enabled = importBridges || importDerp || importTurn || importManifest,
                        onClick = { onApplyPendingNodeBundle(importBridges, importDerp, importTurn, importManifest) },
                    ) {
                        Text("Применить связку")
                    }
                },
                dismissButton = {
                    TextButton(onClick = onDismissPendingNodeBundle) {
                        Text("Отмена")
                    }
                },
            )
        }

        if (showContactSecurityDialog && activeConversation?.isDirect == true) {
            state.activePeerSecurity?.let { sec ->
                ContactSecurityDialog(
                    security = sec,
                    displayName = activeConversation.displayName,
                    onDismiss = { showContactSecurityDialog = false },
                    onMarkVerified = { onMarkContactVerified(sec.peerId) },
                    onClearVerified = { onClearContactVerified(sec.peerId) },
                    onAcceptKeyChange = { onAcceptContactKeyChange(sec.peerId) },
                    onRejectKeyChange = { onRejectContactKeyChange(sec.peerId) },
                    onSetDirectP2pPolicy = { policy -> onSetPeerDirectP2pPolicy(sec.peerId, policy) },
                    onVerifyQrFromImage = { onVerifySafetyNumberFromQrImage(sec.peerId) },
                )
            }
        }

        state.pendingManifestConfirmation?.let { pending ->
            AlertDialog(
                onDismissRequest = onDismissPendingManifestImport,
                title = { Text("Подтверждение импорта манифеста мостов") },
                text = {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            "Источник: ${pending.sourceLabel}",
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = FontWeight.SemiBold,
                        )
                        if (!pending.manifestUrl.isNullOrBlank()) {
                            Text("URL: ${pending.manifestUrl}", style = MaterialTheme.typography.bodySmall)
                        }
                        if (!pending.keyFingerprint.isNullOrBlank()) {
                            Text(
                                if (pending.isNewPublisherKey) {
                                    "⚠️ Новый ключ издателя: ${pending.keyFingerprint}"
                                } else {
                                    "Ключ издателя: ${pending.keyFingerprint}"
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = if (pending.isNewPublisherKey) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface,
                            )
                        }
                        if (!pending.previewSummary.isNullOrBlank()) {
                            Text(pending.previewSummary, style = MaterialTheme.typography.bodySmall)
                        }
                        if (pending.previewBridges.isNotEmpty()) {
                            Text("Мосты в манифесте:", style = MaterialTheme.typography.labelMedium)
                            pending.previewBridges.take(6).forEach { b ->
                                Text("• $b", style = MaterialTheme.typography.bodySmall)
                            }
                        }
                        Text(
                            "Добавляйте только ключи издателей, которым доверяете. Вы можете отозвать любого издателя в один клик в настройках сети.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                },
                confirmButton = {
                    TextButton(onClick = onConfirmPendingManifestImport) {
                        Text("Доверять и импортировать")
                    }
                },
                dismissButton = {
                    TextButton(onClick = onDismissPendingManifestImport) {
                        Text("Отмена")
                    }
                },
            )
        }
    }
}

@Composable
private fun DesktopNavRail(
    selectedSection: DesktopWorkspaceSection,
    unreadTotal: Int,
    onSelectSection: (DesktopWorkspaceSection) -> Unit,
    onOpenUtility: (DesktopUtilityDialog) -> Unit,
    displayName: String?,
) {
    val desktopColors = LocalDesktopColors.current

    Row(modifier = Modifier.fillMaxHeight()) {
        Column(
            modifier = Modifier
                .width(72.dp)
                .fillMaxHeight()
                .background(desktopColors.navRailBg),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Box(
                modifier = Modifier.fillMaxWidth().height(64.dp),
                contentAlignment = Alignment.Center,
            ) {
                Surface(
                    shape = RoundedCornerShape(12.dp),
                    color = desktopColors.cardSurface,
                    border = BorderStroke(1.dp, desktopColors.hairline),
                    modifier = Modifier.size(38.dp),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(
                            text = "A",
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.Bold,
                            color = MaterialTheme.colorScheme.primary,
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(6.dp))

            NavRailIconItem(
                icon = if (selectedSection == DesktopWorkspaceSection.Chats) Icons.Default.ChatBubble else Icons.Outlined.ChatBubbleOutline,
                label = "Чаты",
                selected = selectedSection == DesktopWorkspaceSection.Chats,
                badgeCount = unreadTotal,
                onClick = { onSelectSection(DesktopWorkspaceSection.Chats) },
            )
            NavRailIconItem(
                icon = if (selectedSection == DesktopWorkspaceSection.Calls) Icons.Default.Call else Icons.Outlined.Call,
                label = "Звонки",
                selected = selectedSection == DesktopWorkspaceSection.Calls,
                onClick = { onSelectSection(DesktopWorkspaceSection.Calls) },
            )

            Spacer(modifier = Modifier.weight(1f))

            NavRailIconItem(
                icon = Icons.Outlined.Settings,
                label = "Настройки",
                selected = selectedSection == DesktopWorkspaceSection.Settings,
                onClick = { onSelectSection(DesktopWorkspaceSection.Settings) },
            )

            Box(
                modifier = Modifier
                    .padding(bottom = 16.dp, top = 8.dp)
                    .size(40.dp)
                    .clip(CircleShape)
                    .clickable { onOpenUtility(DesktopUtilityDialog.MyQr) },
            ) {
                InitialsAvatar(name = displayName ?: "A", size = 40.dp, fontSize = 15.sp)
            }
        }
        Box(
            modifier = Modifier
                .width(1.dp)
                .fillMaxHeight()
                .background(desktopColors.hairline),
        )
    }
}

@Composable
private fun NavRailIconItem(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    selected: Boolean,
    badgeCount: Int = 0,
    onClick: () -> Unit,
) {
    val itemBg = if (selected) MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.78f) else Color.Transparent
    val iconTint = if (selected) {
        MaterialTheme.colorScheme.primary
    } else {
        MaterialTheme.colorScheme.onSurfaceVariant
    }

    Box(
        modifier = Modifier
            .padding(horizontal = 10.dp, vertical = 4.dp)
            .size(48.dp)
            .clip(RoundedCornerShape(14.dp))
            .background(itemBg)
            .then(
                if (selected) Modifier.border(
                    width = 1.dp,
                    color = MaterialTheme.colorScheme.primary.copy(alpha = 0.28f),
                    shape = RoundedCornerShape(14.dp),
                ) else Modifier
            )
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (badgeCount > 0) {
            BadgedBox(
                badge = {
                    Badge(containerColor = MaterialTheme.colorScheme.primary) {
                        Text(
                            text = if (badgeCount > 99) "99+" else badgeCount.toString(),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onPrimary,
                        )
                    }
                },
            ) {
                Icon(imageVector = icon, contentDescription = label, tint = iconTint, modifier = Modifier.size(22.dp))
            }
        } else {
            Icon(imageVector = icon, contentDescription = label, tint = iconTint, modifier = Modifier.size(22.dp))
        }
    }
}

@Composable
private fun WorkspaceBottomBar(
    selectedSection: DesktopWorkspaceSection,
    unreadTotal: Int,
    onSelectSection: (DesktopWorkspaceSection) -> Unit,
) {
    val desktopColors = LocalDesktopColors.current
    Column {
        HorizontalDivider(thickness = 1.dp, color = desktopColors.hairline)
        NavigationBar(containerColor = desktopColors.navRailBg, tonalElevation = 0.dp) {
            NavigationBarItem(
                selected = selectedSection == DesktopWorkspaceSection.Chats,
                onClick = { onSelectSection(DesktopWorkspaceSection.Chats) },
                icon = {
                    Box(contentAlignment = Alignment.TopEnd) {
                        Icon(
                            if (selectedSection == DesktopWorkspaceSection.Chats) Icons.Default.ChatBubble else Icons.Outlined.ChatBubbleOutline,
                            contentDescription = null,
                        )
                        if (unreadTotal > 0) {
                            Badge(
                                modifier = Modifier.align(Alignment.TopEnd),
                                containerColor = MaterialTheme.colorScheme.primary,
                            ) {
                                Text(unreadTotal.toString(), color = MaterialTheme.colorScheme.onPrimary)
                            }
                        }
                    }
                },
                label = { Text("Чаты") },
            )
            NavigationBarItem(
                selected = selectedSection == DesktopWorkspaceSection.Calls,
                onClick = { onSelectSection(DesktopWorkspaceSection.Calls) },
                icon = {
                    Icon(
                        if (selectedSection == DesktopWorkspaceSection.Calls) Icons.Default.Call else Icons.Outlined.Call,
                        contentDescription = null,
                    )
                },
                label = { Text("Звонки") },
            )
            NavigationBarItem(
                selected = selectedSection == DesktopWorkspaceSection.Settings,
                onClick = { onSelectSection(DesktopWorkspaceSection.Settings) },
                icon = { Icon(Icons.Outlined.Settings, contentDescription = null) },
                label = { Text("Настройки") },
            )
        }
    }
}

@Composable
private fun ChatWorkspaceSection(
    state: DesktopSessionUiState,
    splitLayout: Boolean,
    threePanelLayout: Boolean,
    conversations: List<DesktopConversationItem>,
    searchQuery: String,
    onSearchQueryChange: (String) -> Unit,
    activeConversation: DesktopConversationItem?,
    onOpenConversation: (String) -> Unit,
    onDraftChange: (String) -> Unit,
    onSendDraft: () -> Unit,
    onRenameContact: (String, String) -> Unit,
    onDeleteMessage: (String) -> Unit,
    onDeleteMessageForEveryone: (String) -> Unit,
    onStartAudioCall: () -> Unit,
    onStartVideoCall: () -> Unit,
    onSendAttachment: () -> Unit,
    onSaveFile: (DesktopChatMessage) -> Unit,
    onClearSendError: () -> Unit,
    onOpenUtility: (DesktopUtilityDialog) -> Unit,
    searchFocusRequester: FocusRequester,
    onSetPeerDirectP2pPolicy: (String, String) -> Unit = { _, _ -> },
    onOpenContactSecurity: () -> Unit = {},
    onAcceptContactKeyChange: (String) -> Unit = {},
    onRejectContactKeyChange: (String) -> Unit = {},
    onStartReply: (DesktopChatMessage) -> Unit = {},
    onStartEdit: (DesktopChatMessage) -> Unit = {},
    onCancelReplyOrEdit: () -> Unit = {},
    onSendReaction: (String, String) -> Unit = { _, _ -> },
    onInviteToGroup: (String, String) -> Unit = { _, _ -> },
    onRemoveGroupMember: (String, String) -> Unit = { _, _ -> },
    onLeaveGroup: (String) -> Unit = {},
) {
    val desktopColors = LocalDesktopColors.current
    Column(modifier = Modifier.fillMaxSize()) {
        ConnectionStatusBar(bridgeStatus = state.bridgeStatus)
        if (splitLayout) {
            Row(modifier = Modifier.weight(1f).fillMaxWidth()) {
                ConversationPane(
                    state = state,
                    conversations = conversations,
                    searchQuery = searchQuery,
                    onSearchQueryChange = onSearchQueryChange,
                    modifier = Modifier
                        .fillMaxHeight()
                        .width(320.dp),
                    onOpenConversation = onOpenConversation,
                    onOpenUtility = onOpenUtility,
                    searchFocusRequester = searchFocusRequester,
                )
                Box(modifier = Modifier.fillMaxHeight().width(1.dp).background(desktopColors.hairline))
                MessagePane(
                    state = state,
                    conversation = activeConversation,
                    modifier = Modifier.weight(1f),
                    onDraftChange = onDraftChange,
                    onSendDraft = onSendDraft,
                    onRenameContact = onRenameContact,
                    onDeleteMessage = onDeleteMessage,
                    onDeleteMessageForEveryone = onDeleteMessageForEveryone,
                    onStartAudioCall = onStartAudioCall,
                    onStartVideoCall = onStartVideoCall,
                    onSendAttachment = onSendAttachment,
                    onSaveFile = onSaveFile,
                    onClearSendError = onClearSendError,
                    onOpenContactSecurity = onOpenContactSecurity,
                    onAcceptContactKeyChange = onAcceptContactKeyChange,
                    onRejectContactKeyChange = onRejectContactKeyChange,
                    onStartReply = onStartReply,
                    onStartEdit = onStartEdit,
                    onCancelReplyOrEdit = onCancelReplyOrEdit,
                    onSendReaction = onSendReaction,
                )
                if (threePanelLayout && activeConversation != null) {
                    Box(modifier = Modifier.fillMaxHeight().width(1.dp).background(desktopColors.hairline))
                    ConversationDetailsPane(
                        state = state,
                        conversation = activeConversation,
                        modifier = Modifier
                            .fillMaxHeight()
                            .width(320.dp),
                        onSaveFile = onSaveFile,
                        onSetPeerDirectP2pPolicy = onSetPeerDirectP2pPolicy,
                        onOpenContactSecurity = onOpenContactSecurity,
                        onInviteToGroup = onInviteToGroup,
                        onRemoveGroupMember = onRemoveGroupMember,
                        onLeaveGroup = onLeaveGroup,
                    )
                }
            }
        } else {
            ConversationPane(
                state = state,
                conversations = conversations,
                searchQuery = searchQuery,
                onSearchQueryChange = onSearchQueryChange,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(0.44f),
                onOpenConversation = onOpenConversation,
                onOpenUtility = onOpenUtility,
                searchFocusRequester = searchFocusRequester,
            )
            HorizontalDivider(thickness = 1.dp, color = desktopColors.hairline)
            MessagePane(
                state = state,
                conversation = activeConversation,
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(0.56f),
                onDraftChange = onDraftChange,
                onSendDraft = onSendDraft,
                onRenameContact = onRenameContact,
                onDeleteMessage = onDeleteMessage,
                onDeleteMessageForEveryone = onDeleteMessageForEveryone,
                onStartAudioCall = onStartAudioCall,
                onStartVideoCall = onStartVideoCall,
                onSendAttachment = onSendAttachment,
                onSaveFile = onSaveFile,
                onClearSendError = onClearSendError,
                onOpenContactSecurity = onOpenContactSecurity,
                onAcceptContactKeyChange = onAcceptContactKeyChange,
                onRejectContactKeyChange = onRejectContactKeyChange,
                onStartReply = onStartReply,
                onStartEdit = onStartEdit,
                onCancelReplyOrEdit = onCancelReplyOrEdit,
                onSendReaction = onSendReaction,
            )
        }
    }
}

@Composable
private fun ConversationPane(
    state: DesktopSessionUiState,
    conversations: List<DesktopConversationItem>,
    searchQuery: String,
    onSearchQueryChange: (String) -> Unit,
    modifier: Modifier,
    onOpenConversation: (String) -> Unit,
    onOpenUtility: (DesktopUtilityDialog) -> Unit,
    searchFocusRequester: FocusRequester,
) {
    val desktopColors = LocalDesktopColors.current
    Column(modifier = modifier.background(desktopColors.conversationListBg)) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            DesktopSearchField(
                query = searchQuery,
                onQueryChange = onSearchQueryChange,
                modifier = Modifier.weight(1f),
                focusRequester = searchFocusRequester,
            )
            IconButton(
                onClick = { onOpenUtility(DesktopUtilityDialog.CreateGroup) },
                modifier = Modifier.size(36.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Group,
                    contentDescription = "Создать группу",
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.size(20.dp),
                )
            }
            IconButton(
                onClick = { onOpenUtility(DesktopUtilityDialog.AddContact) },
                modifier = Modifier.size(36.dp),
            ) {
                Icon(
                    imageVector = Icons.Default.Add,
                    contentDescription = "Добавить контакт",
                    tint = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.size(21.dp),
                )
            }
        }
        HorizontalDivider(thickness = 1.dp, color = desktopColors.hairline)

        if (conversations.isEmpty()) {
            EmptyPane(
                title = if (searchQuery.isBlank()) "Нет чатов" else "Ничего не найдено",
                body = if (searchQuery.isBlank()) {
                    "Добавьте контакт через + или обменяйтесь QR."
                } else {
                    "Попробуйте другой запрос."
                },
                modifier = Modifier.weight(1f).padding(12.dp),
            )
        } else {
            LazyColumn(
                modifier = Modifier.weight(1f),
                contentPadding = PaddingValues(vertical = 6.dp),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                items(conversations, key = { it.id }) { conversation ->
                    val peerId = if (conversation.isDirect) conversation.id.removePrefix("d:") else null
                    ConversationRow(
                        conversation = conversation,
                        selected = conversation.id == state.activeConversationId,
                        isVerified = peerId != null && peerId in state.verifiedContacts,
                        hasKeyChanged = peerId != null && peerId in state.keyChangedPeers,
                        onClick = { onOpenConversation(conversation.id) },
                    )
                }
            }
        }
    }
}

@Composable
private fun DesktopSearchField(
    query: String,
    onQueryChange: (String) -> Unit,
    modifier: Modifier = Modifier,
    focusRequester: FocusRequester? = null,
) {
    val desktopColors = LocalDesktopColors.current
    OutlinedTextField(
        value = query,
        onValueChange = onQueryChange,
        modifier = (if (focusRequester != null) modifier.focusRequester(focusRequester) else modifier).heightIn(min = 38.dp),
        singleLine = true,
        textStyle = MaterialTheme.typography.bodyMedium,
        leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, modifier = Modifier.size(18.dp)) },
        trailingIcon = {
            if (query.isNotBlank()) {
                IconButton(onClick = { onQueryChange("") }) {
                    Icon(Icons.Default.Close, contentDescription = "Очистить поиск", modifier = Modifier.size(16.dp))
                }
            }
        },
        placeholder = { Text("Поиск по чатам", style = MaterialTheme.typography.bodySmall) },
        shape = RoundedCornerShape(12.dp),
        colors = OutlinedTextFieldDefaults.colors(
            focusedContainerColor = desktopColors.composerBg,
            unfocusedContainerColor = desktopColors.composerBg,
            focusedBorderColor = MaterialTheme.colorScheme.primary,
            unfocusedBorderColor = desktopColors.hairline,
        ),
    )
}

@Composable
private fun ConversationDetailsPane(
    state: DesktopSessionUiState,
    conversation: DesktopConversationItem,
    modifier: Modifier = Modifier,
    onSaveFile: (DesktopChatMessage) -> Unit,
    onSetPeerDirectP2pPolicy: (String, String) -> Unit = { _, _ -> },
    onOpenContactSecurity: () -> Unit = {},
    onInviteToGroup: (String, String) -> Unit = { _, _ -> },
    onRemoveGroupMember: (String, String) -> Unit = { _, _ -> },
    onLeaveGroup: (String) -> Unit = {},
) {
    val clipboard = LocalClipboardManager.current
    val rawId = conversation.id.removePrefix("d:").removePrefix("g:")
    val isGroup = conversation.isGroup
    val activeSec = if (!isGroup) state.activePeerSecurity else null
    val isPq = activeSec?.isPostQuantum ?: state.activePeerIsPostQuantum
    val hasKeyChanged = !isGroup && (activeSec?.keyChanged == true || rawId in state.keyChangedPeers)
    val fileMessages = remember(state.messages) {
        state.messages.filter { it.fileId.isNotBlank() || it.text.startsWith("Файл: ") || it.kind == "file" || it.kind == "attachment" }
    }

    Column(
        modifier = modifier
            .verticalScroll(rememberScrollState())
            .padding(16.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        InitialsAvatar(name = conversation.displayName, size = 64.dp, fontSize = 26.sp)
        Column(horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                text = conversation.displayName,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
            )
            Surface(
                shape = RoundedCornerShape(8.dp),
                color = when {
                    isGroup -> MaterialTheme.colorScheme.tertiaryContainer
                    hasKeyChanged -> MaterialTheme.colorScheme.errorContainer
                    activeSec?.verified == true -> Color(0xFF1B5E20).copy(alpha = 0.22f)
                    else -> MaterialTheme.colorScheme.secondaryContainer
                },
            ) {
                Text(
                    text = when {
                        isGroup -> "Группа P2P mesh"
                        hasKeyChanged -> "⚠️ Ключ контакта изменился"
                        activeSec?.verified == true -> "✓ Контакт подтверждён"
                        isPq -> "Прямой диалог PQ-E2EE"
                        else -> "Прямой диалог E2EE (без PQ)"
                    },
                    style = MaterialTheme.typography.labelSmall,
                    color = when {
                        isGroup -> MaterialTheme.colorScheme.onTertiaryContainer
                        hasKeyChanged -> MaterialTheme.colorScheme.onErrorContainer
                        activeSec?.verified == true -> LocalDesktopColors.current.verifiedBadge
                        else -> MaterialTheme.colorScheme.onSecondaryContainer
                    },
                    modifier = Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                )
            }
        }

        HorizontalDivider(thickness = 1.dp, color = LocalDesktopColors.current.hairline)

        SectionCard(
            title = if (isGroup) "Topic ID" else "Peer ID и шифрование",
            body = buildString {
                append(rawId)
                if (!isGroup) {
                    append(
                        if (isPq) {
                            "\n\nШифрование: Post-Quantum (ML-KEM-1024 + X25519 + ChaCha20-Poly1305)."
                        } else {
                            "\n\nШифрование: Классическое E2EE (X25519 + ChaCha20-Poly1305, без PQ)."
                        },
                    )
                    append("\nForward Secrecy: Double Ratchet per-message.")
                    if (activeSec != null) {
                        append(
                            if (activeSec.ikAuthenticated) {
                                "\nКарточка контакта: подпись Ed25519→IK проверена."
                            } else {
                                "\n⚠️ Карточка контакта: устаревшая без подписи IK (сверьте код безопасности)."
                            },
                        )
                        append(
                            when {
                                activeSec.keyChanged -> "\n⚠️ Статус ключа: КЛЮЧ ИЗМЕНИЛСЯ — требуется сверка!"
                                activeSec.verified -> "\nСтатус ключа: подтверждён по коду безопасности."
                                else -> "\nСтатус ключа: не подтверждён."
                            },
                        )
                    }
                } else {
                    append("\n\nТопология: P2P mesh, gossipsub без центрального сервера (до 16 пиров).")
                }
            },
        )

        OutlinedButton(
            onClick = { clipboard.setText(AnnotatedString(rawId)) },
            modifier = Modifier.fillMaxWidth(),
        ) {
            Icon(Icons.Default.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
            Spacer(Modifier.width(8.dp))
            Text("Скопировать ID")
        }

        if (isGroup) {
            val groupInfo = state.activeGroupInfo?.takeIf { it.id == rawId }
            val myPeerId = state.peerId
            val myRole = groupInfo?.members?.firstOrNull { it.peerId == myPeerId }?.role ?: "Member"
            val canKick = myRole.equals("Owner", ignoreCase = true) || myRole.equals("Admin", ignoreCase = true)
            val existingMemberIds = remember(groupInfo) {
                groupInfo?.members?.map { it.peerId }?.toSet().orEmpty()
            }
            val invitableContacts = remember(state.conversations, existingMemberIds) {
                state.conversations.filter { it.isDirect }
                    .map { it.id.removePrefix("d:") to it.displayName }
                    .filter { (pid, _) -> pid.isNotBlank() && pid !in existingMemberIds }
            }
            var showInvitePicker by remember(rawId) { mutableStateOf(false) }

            Surface(
                shape = RoundedCornerShape(12.dp),
                color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier.padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        text = "Участники (${groupInfo?.members?.size ?: 0} / 16)",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                    )
                    if (groupInfo == null || groupInfo.members.isEmpty()) {
                        Text(
                            text = "Список участников синхронизируется…",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        groupInfo.members.forEach { member ->
                            val isSelf = member.peerId == myPeerId
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        text = if (isSelf) "${member.displayName} (Вы)" else member.displayName,
                                        style = MaterialTheme.typography.bodySmall,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    Text(
                                        text = member.role,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                if (canKick && !isSelf) {
                                    IconButton(
                                        onClick = { onRemoveGroupMember(rawId, member.peerId) },
                                        modifier = Modifier.size(28.dp),
                                    ) {
                                        Icon(
                                            Icons.Default.PersonRemove,
                                            contentDescription = "Удалить участника",
                                            tint = MaterialTheme.colorScheme.error,
                                            modifier = Modifier.size(16.dp),
                                        )
                                    }
                                }
                            }
                        }
                    }

                    if (invitableContacts.isNotEmpty()) {
                        OutlinedButton(
                            onClick = { showInvitePicker = !showInvitePicker },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Icon(Icons.Default.PersonAdd, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(Modifier.width(6.dp))
                            Text(if (showInvitePicker) "Скрыть контакты" else "Добавить участника")
                        }
                        if (showInvitePicker) {
                            Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                invitableContacts.take(8).forEach { (pid, name) ->
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.SpaceBetween,
                                    ) {
                                        Text(
                                            text = name,
                                            style = MaterialTheme.typography.bodySmall,
                                            modifier = Modifier.weight(1f),
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                        TextButton(onClick = { onInviteToGroup(rawId, pid) }) {
                                            Text("Пригласить")
                                        }
                                    }
                                }
                            }
                        }
                    }

                    OutlinedButton(
                        onClick = { onLeaveGroup(rawId) },
                        modifier = Modifier.fillMaxWidth(),
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = MaterialTheme.colorScheme.error),
                    ) {
                        Icon(Icons.AutoMirrored.Filled.ExitToApp, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Выйти из группы")
                    }
                }
            }
        }

        if (!isGroup) {
            if (hasKeyChanged) {
                Button(
                    onClick = onOpenContactSecurity,
                    modifier = Modifier.fillMaxWidth(),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
                ) {
                    Icon(Icons.Default.Warning, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(Modifier.width(8.dp))
                    Text("Проверить смену ключа")
                }
            } else {
                OutlinedButton(
                    onClick = onOpenContactSecurity,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(
                        imageVector = if (activeSec?.verified == true) Icons.Default.VerifiedUser else Icons.Default.Security,
                        contentDescription = null,
                        modifier = Modifier.size(16.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                    Text("Код безопасности и ключи")
                }
            }
        }

        if (!isGroup) {
            Surface(
                shape = RoundedCornerShape(12.dp),
                color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier.padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = when (state.activePeerDirectP2pPolicy) {
                            "always_for_media_and_files" -> "⚡ Прямой P2P: звонки и файлы"
                            "ask_per_session" -> "🛡️ Защита IP: на сессию"
                            else -> "🛡️ Защита IP: только реле"
                        },
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "Тексты и фоновая синхронизация всегда идут через реле.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.fillMaxWidth()) {
                        OutlinedButton(
                            onClick = { onSetPeerDirectP2pPolicy(rawId, "never") },
                            modifier = Modifier.weight(1f),
                        ) { Text(if (state.activePeerDirectP2pPolicy == "never") "• Реле" else "Реле", maxLines = 1) }
                        OutlinedButton(
                            onClick = { onSetPeerDirectP2pPolicy(rawId, "ask_per_session") },
                            modifier = Modifier.weight(1f),
                        ) { Text(if (state.activePeerDirectP2pPolicy == "ask_per_session") "• Сессия" else "Сессия", maxLines = 1) }
                        OutlinedButton(
                            onClick = { onSetPeerDirectP2pPolicy(rawId, "always_for_media_and_files") },
                            enabled = state.activePeerVerified,
                            modifier = Modifier.weight(1f),
                        ) { Text(if (state.activePeerDirectP2pPolicy == "always_for_media_and_files") "• Медиа" else "Медиа", maxLines = 1) }
                    }
                }
            }
        }

        Text(
            text = "Вложения и файлы (${fileMessages.size})",
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier.align(Alignment.Start),
        )

        if (fileMessages.isEmpty()) {
            Text(
                text = "В этом диалоге пока нет файлов.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.align(Alignment.Start),
            )
        } else {
            Column(
                modifier = Modifier.fillMaxWidth(),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                fileMessages.takeLast(10).reversed().forEach { msg ->
                    val fileName = msg.text.removePrefix("Файл: ").trim().ifBlank { "attachment_${msg.id.take(6)}" }
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(10.dp),
                        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.5f),
                    ) {
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Icon(
                                imageVector = Icons.Default.FolderOpen,
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.primary,
                                modifier = Modifier.size(20.dp),
                            )
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = fileName,
                                    style = MaterialTheme.typography.bodySmall,
                                    fontWeight = FontWeight.Medium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                                if (msg.fileSize > 0) {
                                    Text(
                                        text = formatFileSize(msg.fileSize),
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                            }
                            IconButton(
                                onClick = { onSaveFile(msg) },
                                modifier = Modifier.size(28.dp),
                            ) {
                                Icon(
                                    imageVector = Icons.Default.FolderOpen,
                                    contentDescription = "Сохранить",
                                    tint = MaterialTheme.colorScheme.primary,
                                    modifier = Modifier.size(16.dp),
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun QuickActionRow(
    primaryTitle: String,
    primaryBody: String,
    primaryAction: () -> Unit,
    secondaryTitle: String,
    secondaryBody: String,
    secondaryAction: () -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        QuickActionTile(
            title = primaryTitle,
            body = primaryBody,
            modifier = Modifier.weight(1f),
            onClick = primaryAction,
        )
        QuickActionTile(
            title = secondaryTitle,
            body = secondaryBody,
            modifier = Modifier.weight(1f),
            onClick = secondaryAction,
        )
    }
}

@Composable
private fun QuickActionTile(
    title: String,
    body: String,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    Surface(
        modifier = modifier.clickable(onClick = onClick),
        shape = RoundedCornerShape(14.dp),
        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f),
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = body,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun ConversationRow(
    conversation: DesktopConversationItem,
    selected: Boolean,
    isVerified: Boolean = false,
    hasKeyChanged: Boolean = false,
    onClick: () -> Unit,
) {
    val desktopColors = LocalDesktopColors.current
    val rowShape = RoundedCornerShape(12.dp)
    val bg = if (selected) MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.56f) else Color.Transparent
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 8.dp)
            .clip(rowShape)
            .background(bg)
            .then(
                if (selected) Modifier.border(
                    width = 1.dp,
                    color = MaterialTheme.colorScheme.primary.copy(alpha = 0.24f),
                    shape = rowShape,
                ) else Modifier
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(11.dp),
    ) {
        InitialsAvatar(name = conversation.displayName, size = 42.dp, fontSize = 15.sp)
        Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(5.dp),
            ) {
                Text(
                    text = conversation.displayName,
                    modifier = Modifier.weight(1f),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = if (conversation.unreadCount > 0 || selected) FontWeight.SemiBold else FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    color = if (selected) {
                        MaterialTheme.colorScheme.onPrimaryContainer
                    } else {
                        MaterialTheme.colorScheme.onSurface
                    },
                )
                if (hasKeyChanged) {
                    Icon(
                        imageVector = Icons.Default.Warning,
                        contentDescription = "Ключ контакта изменился",
                        tint = MaterialTheme.colorScheme.error,
                        modifier = Modifier.size(14.dp),
                    )
                } else if (isVerified) {
                    Icon(
                        imageVector = Icons.Default.VerifiedUser,
                        contentDescription = "Контакт подтверждён",
                        tint = desktopColors.verifiedBadge,
                        modifier = Modifier.size(14.dp),
                    )
                }
                if (conversation.unreadCount > 0) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .background(MaterialTheme.colorScheme.primary, RoundedCornerShape(99.dp))
                            .padding(horizontal = 6.dp, vertical = 1.dp),
                    ) {
                        Text(
                            text = if (conversation.unreadCount > 99) "99+" else conversation.unreadCount.toString(),
                            style = MaterialTheme.typography.labelSmall,
                            fontWeight = FontWeight.SemiBold,
                            color = MaterialTheme.colorScheme.onPrimary,
                        )
                    }
                }
            }
            Text(
                text = conversation.lastMessage.ifBlank { "Сообщений пока нет" },
                style = MaterialTheme.typography.bodySmall,
                color = if (selected) {
                    MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.78f)
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun MessagePane(
    state: DesktopSessionUiState,
    conversation: DesktopConversationItem?,
    modifier: Modifier,
    onDraftChange: (String) -> Unit,
    onSendDraft: () -> Unit,
    onRenameContact: (String, String) -> Unit,
    onDeleteMessage: (String) -> Unit,
    onDeleteMessageForEveryone: (String) -> Unit,
    onStartAudioCall: () -> Unit,
    onStartVideoCall: () -> Unit,
    onSendAttachment: () -> Unit,
    onSaveFile: (DesktopChatMessage) -> Unit,
    onClearSendError: () -> Unit,
    onOpenContactSecurity: () -> Unit = {},
    onAcceptContactKeyChange: (String) -> Unit = {},
    onRejectContactKeyChange: (String) -> Unit = {},
    onStartReply: (DesktopChatMessage) -> Unit = {},
    onStartEdit: (DesktopChatMessage) -> Unit = {},
    onCancelReplyOrEdit: () -> Unit = {},
    onSendReaction: (String, String) -> Unit = { _, _ -> },
) {
    var renameDialogOpen by remember(conversation?.id) { mutableStateOf(false) }
    var renameDraft by remember(conversation?.id) { mutableStateOf(conversation?.displayName.orEmpty()) }
    var pendingDeleteMessage by remember(conversation?.id) { mutableStateOf<DesktopChatMessage?>(null) }

    val desktopColors = LocalDesktopColors.current
    Column(
        modifier = modifier.background(desktopColors.chatAreaBg),
        verticalArrangement = Arrangement.spacedBy(0.dp),
    ) {
        if (!state.actionMessage.isNullOrBlank()) {
            SupportStrip(text = state.actionMessage, isError = state.actionMessageIsError)
        }

        if (conversation == null) {
            EmptyPane(
                title = "Выберите чат",
                body = "Откройте диалог слева или добавьте новый контакт.",
            )
            return
        }

        val directPeerId = if (conversation.isDirect) conversation.id.removePrefix("d:") else null
        val activeSec = if (conversation.isDirect) state.activePeerSecurity else null
        val isPq = activeSec?.isPostQuantum ?: state.activePeerIsPostQuantum
        val isVerified = activeSec?.verified == true || (directPeerId != null && directPeerId in state.verifiedContacts)
        val hasPersistentKeyChange = conversation.isDirect && (
            activeSec?.keyChanged == true || (directPeerId != null && directPeerId in state.keyChangedPeers)
        )

        // Chat header
        Surface(
            modifier = Modifier.fillMaxWidth(),
            color = MaterialTheme.colorScheme.surface,
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 16.dp, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                val callBusy = state.incomingCall != null || state.activeCalls.isNotEmpty()
                InitialsAvatar(
                    name = conversation.displayName,
                    size = 36.dp,
                    fontSize = 14.sp,
                    isOnline = state.bridgeStatus?.irohReady,
                )
                Column(
                    modifier = Modifier.weight(1f),
                    verticalArrangement = Arrangement.spacedBy(1.dp),
                ) {
                    Text(
                        text = conversation.displayName,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    Text(
                        text = when {
                            conversation.isGroup -> "Групповой диалог"
                            hasPersistentKeyChange -> "⚠️ Ключ безопасности изменился"
                            else -> buildString {
                                append(if (isPq) "PQ-E2EE" else "E2EE (без PQ)")
                                if (isVerified) append(" • Подтверждён")
                                if (state.callAvailability?.available == true) append(" • Звонки доступны")
                            }
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = if (hasPersistentKeyChange) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }

                if (conversation.isDirect) {
                    IconButton(onClick = onOpenContactSecurity) {
                        Icon(
                            imageVector = when {
                                hasPersistentKeyChange -> Icons.Default.Warning
                                isVerified -> Icons.Default.VerifiedUser
                                else -> Icons.Default.Security
                            },
                            contentDescription = "Код безопасности и ключи",
                            tint = when {
                                hasPersistentKeyChange -> MaterialTheme.colorScheme.error
                                activeSec != null && !activeSec.ikAuthenticated -> MaterialTheme.colorScheme.error
                                isVerified -> desktopColors.verifiedBadge
                                else -> MaterialTheme.colorScheme.onSurfaceVariant
                            },
                            modifier = Modifier.size(20.dp),
                        )
                    }
                    IconButton(onClick = { renameDialogOpen = true }) {
                        Icon(Icons.Default.Edit, contentDescription = "Переименовать", modifier = Modifier.size(18.dp))
                    }
                }
                IconButton(onClick = onStartAudioCall, enabled = !callBusy) {
                    Icon(
                        Icons.Default.Call,
                        contentDescription = if (conversation.isGroup) "Групповой звонок" else "Голосовой звонок",
                    )
                }
                IconButton(onClick = onStartVideoCall, enabled = !callBusy) {
                    Icon(
                        Icons.Default.Videocam,
                        contentDescription = if (conversation.isGroup) "Групповой видеозвонок" else "Видеозвонок",
                    )
                }
            }
        }
        HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f))

        // Stage 3: Persistent ContactKeyChanged alert banner in direct chat
        if (hasPersistentKeyChange && directPeerId != null) {
            val pending = activeSec?.pending
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 8.dp),
                shape = RoundedCornerShape(12.dp),
                color = MaterialTheme.colorScheme.errorContainer,
            ) {
                Column(
                    modifier = Modifier.padding(12.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Default.Warning,
                            contentDescription = null,
                            tint = MaterialTheme.colorScheme.onErrorContainer,
                            modifier = Modifier.size(20.dp),
                        )
                        Text(
                            text = "Ключ безопасности контакта изменился",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.Bold,
                            color = MaterialTheme.colorScheme.onErrorContainer,
                        )
                    }
                    Text(
                        text = if (pending?.ikAuthenticated == true) {
                            "Получена подписанная карточка с новым ключом шифрования (переустановка или новое устройство). Сверьте код безопасности по другому каналу перед принятием."
                        } else {
                            "ВНИМАНИЕ: новый ключ пришёл БЕЗ подписи владельца (устаревшая карточка или возможна MITM-атака!). Не принимайте его без личной сверки кода."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                    )
                    if (!pending?.safetyNumberFormatted.isNullOrBlank()) {
                        Text(
                            text = "Новый код: ${pending?.safetyNumberFormatted}",
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            color = MaterialTheme.colorScheme.onErrorContainer,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        OutlinedButton(onClick = onOpenContactSecurity) {
                            Text("Проверить код")
                        }
                        Button(
                            onClick = { onAcceptContactKeyChange(directPeerId) },
                            colors = ButtonDefaults.buttonColors(
                                containerColor = MaterialTheme.colorScheme.error,
                                contentColor = MaterialTheme.colorScheme.onError,
                            ),
                        ) {
                            Text("Принять новый ключ")
                        }
                        TextButton(onClick = { onRejectContactKeyChange(directPeerId) }) {
                            Text("Отклонить", color = MaterialTheme.colorScheme.onErrorContainer)
                        }
                    }
                }
            }
        } else if (conversation.isDirect && activeSec != null && !activeSec.ikAuthenticated && !activeSec.verified) {
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 12.dp, vertical = 6.dp),
                shape = RoundedCornerShape(10.dp),
                color = MaterialTheme.colorScheme.errorContainer.copy(alpha = 0.55f),
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        imageVector = Icons.Default.Warning,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.size(16.dp),
                    )
                    Text(
                        text = "Устаревшая карточка контакта без подписи ключа шифрования (ik_authenticated=false). Сверьте код безопасности.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.weight(1f),
                    )
                    TextButton(onClick = onOpenContactSecurity) {
                        Text("Проверить")
                    }
                }
            }
        }

        val listState = rememberLazyListState()
        LaunchedEffect(state.messages.size, conversation.id) {
            if (state.messages.isNotEmpty()) {
                listState.scrollToItem(state.messages.lastIndex)
            }
        }

        if (state.messages.isEmpty()) {
            EmptyPane(
                title = "Сообщений пока нет",
                body = "Отправьте первое сообщение в этом диалоге.",
                modifier = Modifier.weight(1f),
            )
        } else {
            LazyColumn(
                modifier = Modifier.weight(1f).padding(horizontal = 8.dp),
                state = listState,
                verticalArrangement = Arrangement.spacedBy(2.dp),
                contentPadding = PaddingValues(vertical = 8.dp),
            ) {
                items(state.messages, key = { it.id }) { message ->
                    MessageBubble(
                        message = message,
                        isDownloadable = !message.isMine &&
                            (message.kind == "file" || message.kind == "blob_ref") &&
                            message.fileId in state.downloadableFileIds,
                        onSaveFile = onSaveFile,
                        onRequestDelete = { pendingDeleteMessage = it },
                        onReply = onStartReply,
                        onEdit = onStartEdit,
                        onToggleReaction = { emoji -> onSendReaction(message.id, emoji) },
                    )
                }
                if (state.activePeerTyping) {
                    item(key = "peer_typing_indicator") {
                        Row(
                            modifier = Modifier.padding(horizontal = 12.dp, vertical = 4.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            TypingIndicator()
                            Text(
                                text = "печатает…",
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                }
            }
        }

        if (!state.sendError.isNullOrBlank()) {
            SupportStrip(text = state.sendError, isError = true)
            LaunchedEffect(state.sendError) {
                delay(4000)
                onClearSendError()
            }
        }

        HorizontalDivider(thickness = 1.dp, color = desktopColors.hairline)

        val activeReply = state.replyToMessage
        val activeEdit = state.editingMessage
        if (activeReply != null || activeEdit != null) {
            Surface(
                color = MaterialTheme.colorScheme.secondaryContainer.copy(alpha = 0.5f),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(
                        imageVector = if (activeEdit != null) Icons.Default.Edit else Icons.AutoMirrored.Filled.Reply,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.size(16.dp),
                    )
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = if (activeEdit != null) "Редактирование сообщения"
                            else "Ответ: ${activeReply?.senderName?.ifBlank { if (activeReply.isMine) "Вы" else "Собеседник" }}",
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = MaterialTheme.colorScheme.primary,
                        )
                        Text(
                            text = (activeEdit?.text ?: activeReply?.text).orEmpty().take(80),
                            style = MaterialTheme.typography.bodySmall,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    IconButton(onClick = onCancelReplyOrEdit, modifier = Modifier.size(28.dp)) {
                        Icon(Icons.Default.Close, contentDescription = "Отмена", modifier = Modifier.size(16.dp))
                    }
                }
            }
        }

        Box(modifier = Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 6.dp)) {
            DesktopMessageComposer(
                draft = state.draft,
                onDraftChange = onDraftChange,
                onSendDraft = onSendDraft,
                attachmentEnabled = conversation.isDirect,
                onAttachFile = onSendAttachment,
                modifier = Modifier.fillMaxWidth(),
            )
        }

        if (renameDialogOpen && conversation.isDirect) {
            RenameContactDialog(
                initialValue = renameDraft,
                onValueChange = { renameDraft = it },
                onDismiss = { renameDialogOpen = false },
                onConfirm = {
                    onRenameContact(conversation.id.removePrefix("d:"), renameDraft)
                    renameDialogOpen = false
                },
            )
        }

        pendingDeleteMessage?.let { message ->
            DeleteMessageDialog(
                canDeleteForEveryone = conversation.isDirect && message.isMine,
                onDismiss = { pendingDeleteMessage = null },
                onDeleteLocal = {
                    onDeleteMessage(message.id)
                    pendingDeleteMessage = null
                },
                onDeleteForEveryone = {
                    onDeleteMessageForEveryone(message.id)
                    pendingDeleteMessage = null
                },
            )
        }
    }
}

@Composable
private fun DesktopMessageComposer(
    draft: String,
    onDraftChange: (String) -> Unit,
    onSendDraft: () -> Unit,
    attachmentEnabled: Boolean,
    onAttachFile: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val desktopColors = LocalDesktopColors.current
    Surface(
        modifier = modifier,
        shape = RoundedCornerShape(22.dp),
        color = desktopColors.composerBg,
        border = BorderStroke(1.dp, desktopColors.composerBorder),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 8.dp, vertical = 4.dp),
            verticalAlignment = Alignment.Bottom,
            horizontalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            IconButton(
                onClick = onAttachFile,
                enabled = attachmentEnabled,
                modifier = Modifier.size(36.dp),
            ) {
                Icon(
                    Icons.Default.FolderOpen,
                    contentDescription = "Прикрепить файл",
                    modifier = Modifier.size(20.dp),
                    tint = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            OutlinedTextField(
                value = draft,
                onValueChange = onDraftChange,
                modifier = Modifier.weight(1f),
                placeholder = { Text("Сообщение") },
                minLines = 1,
                maxLines = 3,
                shape = RoundedCornerShape(14.dp),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Send),
                keyboardActions = KeyboardActions(onSend = { onSendDraft() }),
                colors = OutlinedTextFieldDefaults.colors(
                    focusedContainerColor = Color.Transparent,
                    unfocusedContainerColor = Color.Transparent,
                    disabledContainerColor = Color.Transparent,
                    focusedBorderColor = Color.Transparent,
                    unfocusedBorderColor = Color.Transparent,
                    disabledBorderColor = Color.Transparent,
                ),
            )
            FilledIconButton(
                onClick = onSendDraft,
                enabled = draft.isNotBlank(),
                modifier = Modifier.size(38.dp),
            ) {
                Icon(
                    imageVector = Icons.AutoMirrored.Filled.Send,
                    contentDescription = "Отправить сообщение",
                    modifier = Modifier.size(18.dp),
                )
            }
        }
    }
}

@Composable
private fun MessageBubble(
    message: DesktopChatMessage,
    isDownloadable: Boolean,
    onSaveFile: (DesktopChatMessage) -> Unit,
    onRequestDelete: (DesktopChatMessage) -> Unit,
    onReply: (DesktopChatMessage) -> Unit = {},
    onEdit: (DesktopChatMessage) -> Unit = {},
    onToggleReaction: (String) -> Unit = {},
) {
    val desktopColors = LocalDesktopColors.current
    var showReactionBar by remember(message.id) { mutableStateOf(false) }
    val bubbleShape = if (message.isMine) {
        RoundedCornerShape(topStart = 18.dp, topEnd = 18.dp, bottomStart = 18.dp, bottomEnd = 5.dp)
    } else {
        RoundedCornerShape(topStart = 18.dp, topEnd = 18.dp, bottomStart = 5.dp, bottomEnd = 18.dp)
    }
    val bubbleBg = if (message.isMine) desktopColors.myBubbleBg else desktopColors.theirBubbleBg
    val bubbleBorder = if (message.isMine) null else BorderStroke(0.75.dp, desktopColors.theirBubbleBorder)
    val textColor = if (message.isMine) desktopColors.myBubbleText else desktopColors.theirBubbleText
    val metaColor = if (message.isMine) desktopColors.myBubbleMeta else desktopColors.theirBubbleMeta
    val fileAccent = if (message.isMine) textColor else MaterialTheme.colorScheme.primary

    Row(
        modifier = Modifier.fillMaxWidth().padding(vertical = 1.dp),
        verticalAlignment = Alignment.Bottom,
        horizontalArrangement = if (message.isMine) Arrangement.End else Arrangement.Start,
    ) {
        if (!message.isMine) Spacer(modifier = Modifier.width(8.dp))

        Surface(
            modifier = Modifier.widthIn(max = 480.dp),
            shape = bubbleShape,
            color = bubbleBg,
            contentColor = textColor,
            border = bubbleBorder,
        ) {
            Column(
                modifier = Modifier.padding(start = 13.dp, end = 13.dp, top = 9.dp, bottom = 7.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                if (!message.isMine && message.senderName.isNotBlank()) {
                    Text(
                        text = message.senderName,
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.primary,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
                if (!message.replyToText.isNullOrBlank()) {
                    Surface(
                        shape = RoundedCornerShape(8.dp),
                        color = if (message.isMine) Color.Black.copy(alpha = 0.16f)
                        else MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.7f),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "↩ ${message.replyToText.take(90)}",
                            style = MaterialTheme.typography.labelSmall,
                            color = metaColor,
                            maxLines = 2,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 5.dp),
                        )
                    }
                }
                if (message.kind == "file" || message.kind == "blob_ref") {
                    val isImage = message.mimeType.startsWith("image/")
                    val fileName = message.text.removePrefix("Файл: ").trim().ifBlank { "Файл" }
                    Row(
                        modifier = Modifier
                            .widthIn(min = 180.dp)
                            .clip(RoundedCornerShape(10.dp))
                            .background(if (message.isMine) Color.Black.copy(alpha = 0.14f) else MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f))
                            .padding(horizontal = 10.dp, vertical = 8.dp),
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(
                            imageVector = if (isImage) Icons.Default.Image else Icons.Default.FolderOpen,
                            contentDescription = null,
                            tint = fileAccent,
                            modifier = Modifier.size(24.dp),
                        )
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = fileName,
                                style = MaterialTheme.typography.bodyMedium,
                                color = textColor,
                                maxLines = 2,
                                overflow = TextOverflow.Ellipsis,
                                fontWeight = FontWeight.Medium,
                            )
                            if (message.fileSize > 0L) {
                                Text(
                                    text = formatFileSize(message.fileSize),
                                    style = MaterialTheme.typography.labelSmall,
                                    color = metaColor,
                                )
                            }
                        }
                        if (!message.isMine) {
                            TextButton(
                                onClick = { onSaveFile(message) },
                                enabled = isDownloadable,
                            ) {
                                Text(
                                    text = if (message.kind == "blob_ref") "Скачать" else "Сохранить",
                                    style = MaterialTheme.typography.labelMedium,
                                )
                            }
                        }
                    }
                } else {
                    SelectionContainer {
                        Text(
                            text = message.text,
                            style = MaterialTheme.typography.bodyMedium,
                            color = textColor,
                        )
                    }
                }
                if (message.reactions.isNotEmpty()) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        message.reactions.forEach { (emoji, count) ->
                            val selected = emoji in message.myReactions
                            Surface(
                                shape = RoundedCornerShape(999.dp),
                                color = if (selected) {
                                    MaterialTheme.colorScheme.primary.copy(alpha = 0.25f)
                                } else {
                                    MaterialTheme.colorScheme.surface.copy(alpha = 0.22f)
                                },
                                modifier = Modifier.clickable { onToggleReaction(emoji) },
                            ) {
                                Text(
                                    text = "$emoji $count",
                                    style = MaterialTheme.typography.labelSmall,
                                    color = textColor,
                                    modifier = Modifier.padding(horizontal = 6.dp, vertical = 2.dp),
                                )
                            }
                        }
                    }
                }
                if (showReactionBar) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        listOf("👍", "❤️", "😂", "🔥", "👀").forEach { emoji ->
                            Text(
                                text = emoji,
                                style = MaterialTheme.typography.bodyMedium,
                                modifier = Modifier
                                    .clip(RoundedCornerShape(6.dp))
                                    .clickable {
                                        onToggleReaction(emoji)
                                        showReactionBar = false
                                    }
                                    .padding(horizontal = 4.dp, vertical = 2.dp),
                            )
                        }
                    }
                }
                Row(
                    modifier = Modifier.align(Alignment.End),
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (message.isEdited) {
                        Text(
                            text = "ред.",
                            style = MaterialTheme.typography.labelSmall,
                            color = metaColor,
                        )
                    }
                    Text(
                        text = formatTimestamp(message.timestampMs),
                        style = MaterialTheme.typography.labelSmall,
                        color = metaColor,
                    )
                    if (message.isMine) {
                        Text(
                            text = when (message.status) {
                                "delivered" -> "✓✓"
                                "read" -> "✓✓"
                                else -> "✓"
                            },
                            style = MaterialTheme.typography.labelSmall,
                            color = metaColor,
                        )
                    }
                }
            }
        }

        Column(verticalArrangement = Arrangement.spacedBy(0.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(0.dp)) {
                IconButton(
                    onClick = { onReply(message) },
                    modifier = Modifier.size(26.dp),
                ) {
                    Icon(
                        Icons.AutoMirrored.Filled.Reply,
                        contentDescription = "Ответить",
                        tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.45f),
                        modifier = Modifier.size(14.dp),
                    )
                }
                IconButton(
                    onClick = { showReactionBar = !showReactionBar },
                    modifier = Modifier.size(26.dp),
                ) {
                    Text("☺", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.55f))
                }
                if (message.isMine && message.kind == "text") {
                    IconButton(
                        onClick = { onEdit(message) },
                        modifier = Modifier.size(26.dp),
                    ) {
                        Icon(
                            Icons.Default.Edit,
                            contentDescription = "Редактировать",
                            tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.45f),
                            modifier = Modifier.size(14.dp),
                        )
                    }
                }
                IconButton(
                    onClick = { onRequestDelete(message) },
                    modifier = Modifier.size(26.dp),
                ) {
                    Icon(
                        Icons.Default.Delete,
                        contentDescription = "Удалить",
                        tint = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.35f),
                        modifier = Modifier.size(14.dp),
                    )
                }
            }
        }

        if (message.isMine) Spacer(modifier = Modifier.width(4.dp))
    }
}

@Composable
private fun RenameContactDialog(
    initialValue: String,
    onValueChange: (String) -> Unit,
    onDismiss: () -> Unit,
    onConfirm: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Имя контакта") },
        text = {
            OutlinedTextField(
                value = initialValue,
                onValueChange = onValueChange,
                modifier = Modifier.fillMaxWidth(),
                singleLine = true,
                placeholder = { Text("Новое имя") },
            )
        },
        confirmButton = {
            TextButton(onClick = onConfirm) {
                Text("Сохранить")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("Отмена")
            }
        },
    )
}

@Composable
private fun DeleteMessageDialog(
    canDeleteForEveryone: Boolean,
    onDismiss: () -> Unit,
    onDeleteLocal: () -> Unit,
    onDeleteForEveryone: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Удалить сообщение?") },
        text = {
            Text(
                if (canDeleteForEveryone) {
                    "Можно удалить сообщение только у себя или отправить удаление у всех участников direct chat."
                } else {
                    "Сообщение будет удалено только локально."
                },
            )
        },
        confirmButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (canDeleteForEveryone) {
                    TextButton(onClick = onDeleteForEveryone) {
                        Text("У всех")
                    }
                }
                TextButton(onClick = onDeleteLocal) {
                    Text("Удалить")
                }
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("Отмена")
            }
        },
    )
}

@Composable
private fun CallsPane(
    state: DesktopSessionUiState,
    onRefreshWorkspace: () -> Unit,
    onOpenUtility: (DesktopUtilityDialog) -> Unit,
    onAnswerIncomingCall: () -> Unit,
    onDeclineIncomingCall: () -> Unit,
    onHangupActiveCall: (String, String) -> Unit,
    onHangupGroupCall: (String) -> Unit,
) {
    val listedActiveCalls = state.activeCalls.filter { it.groupId != null }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (!state.actionMessage.isNullOrBlank()) {
            SupportStrip(text = state.actionMessage, isError = state.actionMessageIsError)
        }

        SectionCard(
            title = "Voice/video preflight",
            body = buildString {
                val availability = state.callAvailability
                append("Статус: ")
                append(
                    when {
                        availability == null -> "runtime ещё не сообщил call preflight"
                        availability.available -> "маршрут готов для realtime-звонков"
                        else -> "маршрут пока не готов"
                    },
                )
                if (!availability?.detail.isNullOrBlank()) {
                    append("\n")
                    append(availability?.detail)
                }
                if (state.activeCalls.isNotEmpty()) {
                    append("\nАктивных звонков: ")
                    append(state.activeCalls.size)
                }
                if (state.incomingCall != null) {
                    append("\nВходящий: ")
                    append(state.incomingCall.displayName)
                }
            },
        )

        if (listedActiveCalls.isNotEmpty()) {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                listedActiveCalls.forEach { activeCall ->
                    ActiveCallCard(
                        activeCall = activeCall,
                        usesThirdPartyTurn = state.allowPublicTurnFallback || state.customTurnUrl.isNotBlank(),
                        onHangupActiveCall = onHangupActiveCall,
                        onHangupGroupCall = onHangupGroupCall,
                    )
                }
            }
        }

        SectionCard(
            title = "История вызовов",
            body = buildString {
                append("Записей: ")
                append(state.callHistory.size)
                append("\nЗвонки: ")
                append(if (state.bridgeStatus?.capabilities?.realtimeCalls == true) "доступны" else "недоступны")
                append("\nМаршрут: ")
                append(state.bridgeStatus?.lastRoute ?: "нет данных")
            },
        )
        SectionCard(
            title = "Текущее состояние runtime",
            body = buildString {
                append("Профиль: ")
                append(state.displayName ?: "не загружен")
                append("\nPeer: ")
                append(state.peerId?.let(::shortId) ?: "нет")
                append("\nBridge: ")
                append(if (state.bridgeStatus?.hasWorking == true) "есть рабочий маршрут" else "маршрут не подтверждён")
            },
        )

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            QuickActionTile(
                title = "Bridge",
                body = "Профиль сети",
                modifier = Modifier.weight(1f),
                onClick = { onOpenUtility(DesktopUtilityDialog.Bridge) },
            )
            QuickActionTile(
                title = "Обновить",
                body = "Обновить состояние",
                modifier = Modifier.weight(1f),
                onClick = onRefreshWorkspace,
            )
        }

        if (state.callHistory.isEmpty()) {
            EmptyPane(
                title = "История вызовов пуста",
                body = "Здесь появятся завершённые звонки.",
                modifier = Modifier.weight(1f),
            )
        } else {
            LazyColumn(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                items(state.callHistory, key = { entry -> entry.callId.ifBlank { entry.peerId + entry.startedAtMs } }) { entry ->
                    CallHistoryRow(entry = entry)
                }
            }
        }
    }
}

@Composable
private fun SettingsPane(
    state: DesktopSessionUiState,
    onSelectChats: () -> Unit,
    onOpenUtility: (DesktopUtilityDialog) -> Unit,
    onSetThemeMode: (ThemeMode) -> Unit,
    onRequestIdentityExportPreview: () -> Unit,
    onClearIdentityExportPreview: () -> Unit,
    onExportIdentityToFile: () -> Unit,
    onSetConnectionProfile: (String) -> Unit,
    onSetRelayOnly: (Boolean) -> Unit,
    onOpenDataDirectory: () -> Unit,
    onOpenLogFile: () -> Unit,
    onRefreshWorkspace: () -> Unit,
    onSetPin: suspend (String) -> String?,
    onSetPinBundle: suspend (String, String?, String?, Boolean, Boolean) -> String? = { p, _, _, _, _ -> onSetPin(p) },
    onChangePin: suspend (String, String) -> String?,
    onChangePinBundle: suspend (String, String, String?, String?, Boolean, Boolean) -> String? = { c, n, _, _, _, _ -> onChangePin(c, n) },
    onDisablePin: suspend (String) -> String?,
    onExportRecoveryBundle: suspend (String) -> String? = { "Недоступно" },
    onSetAllowScreenshots: (Boolean) -> Unit = {},
    onSetLockOnMinimize: (Boolean) -> Unit = {},
    onSetSyncServerPort: (Int) -> Unit = {},
    onSetWipeOnMaxPinFailures: (Boolean) -> Unit = {},
    onSetPatternRecheckDays: (Int) -> Unit = {},
    onSetP2pRadioEnabled: (Boolean) -> Unit = {},
    onSetMinimizeToTrayOnClose: (Boolean) -> Unit = {},
    onSetHideNotificationPreview: (Boolean) -> Unit = {},
    onLogout: () -> Unit,
) {
    var pinDialogMode by remember { mutableStateOf<PinDialogMode?>(null) }
    var showRecoveryExportDialog by remember { mutableStateOf(false) }
    var syncPortDraft by remember(state.syncServerPort) { mutableStateOf(state.syncServerPort.toString()) }
    var showLogoutConfirm by remember { mutableStateOf(false) }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(14.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        if (!state.actionMessage.isNullOrBlank()) {
            SupportStrip(text = state.actionMessage, isError = state.actionMessageIsError)
        }

        SectionCard(
            title = "Профиль",
            body = buildString {
                append("Имя: ")
                append(state.displayName ?: "не задано")
                append("\nPeer ID: ")
                append(state.peerId?.let(::shortId) ?: "не загружен")
                append("\nДиалогов: ")
                append(state.conversations.size)
                append("\nContact card: ")
                append(if (state.contactCardJson.isNullOrBlank()) "не загружена" else "готова")
            },
        )
        SectionCard(
            title = "Desktop runtime",
            body = buildString {
                append("Тема: ")
                append(themeModeLabel(state.themeMode))
                append("\nCensorship: ")
                append(state.censorshipLevel)
                append("\nПрофиль: ")
                append(profileLabel(state.bridgeStatus?.connectionProfile ?: "auto"))
                append("\nRelay-only: ")
                append(if (state.bridgeStatus?.relayOnly == true) "вкл" else "выкл")
                append("\nStack: ")
                append(state.bridgeStatus?.transportStack ?: "unknown")
                append("\nMailbox: ")
                append(state.bridgeStatus?.bridgeMailboxDepth ?: 0)
                append("\nRadio Mesh: ")
                append(if (state.p2pRadioActive) "активна (пиров: ${state.p2pRadioPeersCount})" else "в режиме ожидания")
            },
        )

        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(14.dp),
            color = MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.35f),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(14.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        text = "Свои узлы и реле (QR-мастер)",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "Мостов: ${state.bridgeStatus?.bridges?.size ?: 0} • Своих DERP: ${state.customRelays.size} • Умная вставка, RTT-проверка и экспорт QR-связки.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Button(onClick = { onOpenUtility(DesktopUtilityDialog.Bridge) }) {
                    Text("Открыть мастер")
                }
            }
        }

        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(14.dp),
            color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
        ) {
            Column(
                modifier = Modifier.padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Сворачивать в трей по [X]", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                        Text(
                            "Держит P2P-соединение в системном трее Windows (закрыть полностью можно через меню иконки в трее).",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Switch(checked = state.minimizeToTrayOnClose, onCheckedChange = onSetMinimizeToTrayOnClose)
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Скрывать текст в Windows-уведомлениях", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                        Text(
                            "Режим приватности: уведомления показывают факт сообщения/звонка без имени отправителя и текста.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Switch(checked = state.hideNotificationPreview, onCheckedChange = onSetHideNotificationPreview)
                }
            }
        }

        val isRelayOnly = state.bridgeStatus?.relayOnly == true
        Surface(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(14.dp),
            color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.55f),
        ) {
            Column(
                modifier = Modifier.padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = "Локальная радиосеть (Off-Grid LAN Mesh)",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = when {
                                isRelayOnly -> "Заблокирована режимом Relay-only (защита IP/локального присутствия)"
                                state.p2pRadioActive -> "Активна (LAN Multicast 239.255.42.99:45824) • Подтверждённых пиров: ${state.p2pRadioPeersCount}"
                                else -> "Отключена по умолчанию (opt-in). Включайте только в доверенной локальной сети."
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Switch(
                        checked = state.p2pRadioEnabled && !isRelayOnly,
                        enabled = !isRelayOnly,
                        onCheckedChange = onSetP2pRadioEnabled,
                    )
                }
                Text(
                    text = "Протокол: подписанный ротируемый BeaconV2 (Ed25519) • CompactFrame v1 (TTL≤5) • DTN Store-and-Forward • Без UDP ACK-рефлексии.",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }

        ThemeModeSelector(
            currentThemeMode = state.themeMode,
            onThemeModeSelected = onSetThemeMode,
        )

        ConnectionProfileSelector(
            currentProfile = state.bridgeStatus?.connectionProfile ?: "auto",
            onProfileSelected = onSetConnectionProfile,
        )

        RelayOnlyRow(
            enabled = state.bridgeStatus?.relayOnly == true,
            onToggle = onSetRelayOnly,
        )

        SectionCard(
            title = "Быстрый вход по PIN",
            body = buildString {
                append("Статус: ")
                append(if (state.pinEnabled) "включён" else "выключен")
                append("\nРезервный вход: рисунок")
            },
        )

        if (state.pinEnabled) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = { pinDialogMode = PinDialogMode.Change },
                    modifier = Modifier.weight(1f),
                ) {
                    Text("Изменить PIN")
                }
                OutlinedButton(
                    onClick = { pinDialogMode = PinDialogMode.Disable },
                    modifier = Modifier.weight(1f),
                ) {
                    Text("Отключить PIN")
                }
            }
        } else {
            OutlinedButton(
                onClick = { pinDialogMode = PinDialogMode.Set },
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text("Включить PIN")
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            QuickActionTile(
                title = "Мой QR",
                body = "Показать контакт",
                modifier = Modifier.weight(1f),
                onClick = { onOpenUtility(DesktopUtilityDialog.MyQr) },
            )
            QuickActionTile(
                title = "Bridge",
                body = "Открыть сеть",
                modifier = Modifier.weight(1f),
                onClick = { onOpenUtility(DesktopUtilityDialog.Bridge) },
            )
        }

        SectionCard(
            title = "Bridge status",
            body = bridgeSummaryText(state.bridgeStatus),
        )

        SectionCard(
            title = "Storage",
            body = buildString {
                append("Core data dir: ")
                append(state.dataDirPath.ifBlank { "неизвестно" })
                append("\nLog file: ")
                append(state.logFilePath.ifBlank { "неизвестно" })
            },
        )

        val anchorLabel = when (state.pinAnchorBackend) {
            "tpm2" -> "Аппаратный TPM 2.0 (NCrypt)"
            "dpapi_entropy" -> "DPAPI + MachineGuid/Entropy (TPM 2.0 недоступен!)"
            "session_ram" -> "Сессионный PIN в RAM (0 секретов на диске)"
            else -> "Не активен"
        }
        SectionCard(
            title = "Безопасность Windows & PIN v2",
            body = buildString {
                append("Хранилище PIN: ")
                append(if (state.pinEnabled) "ADPV3 (3-слотовое Plausible Deniability)" else "Выключено")
                append("\nЯкорь устройства: ")
                append(anchorLabel)
                append("\nClean PIN: ")
                append(if (state.cleanPinEnabled) "настроен" else "нет")
                append(" | Kill PIN: ")
                append(if (state.killPinEnabled) "настроен" else "нет")
                append("\nЗащита от скриншотов (WDA_EXCLUDEFROMCAPTURE): ")
                append(if (state.allowScreenshots) "ОТКЛЮЧЕНА" else "Активна")
                append("\nБлокировка при сворачивании: ")
                append(if (state.lockOnMinimize) "Включена" else "Отключена")
                append("\nПерепроверка узора: ")
                append(if (state.patternRecheckIntervalDays <= 0) "выкл" else "раз в ${state.patternRecheckIntervalDays} дн.")
                append("\nАнти-брутфорс PIN: ")
                append(if (state.wipeOnMaxPinFailures) "Полный Wipe (10 ошибок)" else "Crypto-Shred PIN (6 ошибок, БД цела)")
            },
        )
        if (state.pinAnchorBackend == "dpapi_entropy") {
            SupportStrip(
                text = "Внимание: TPM 2.0 не обнаружен. Для максимальной защиты используйте «Сессионный PIN до перезагрузки ПК».",
                isError = true,
            )
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            OutlinedButton(
                onClick = { onSetAllowScreenshots(!state.allowScreenshots) },
                modifier = Modifier.weight(1f),
            ) {
                Text(if (state.allowScreenshots) "Запретить скриншоты" else "Разрешить скриншоты")
            }
            OutlinedButton(
                onClick = { onSetLockOnMinimize(!state.lockOnMinimize) },
                modifier = Modifier.weight(1f),
            ) {
                Text(if (state.lockOnMinimize) "Не блокировать при сворачивании" else "Блокировать при сворачивании")
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            OutlinedButton(
                onClick = { onSetWipeOnMaxPinFailures(!state.wipeOnMaxPinFailures) },
                modifier = Modifier.weight(1f),
            ) {
                Text(if (state.wipeOnMaxPinFailures) "Переключить на Crypto-Shred" else "Включить Wipe при 10 ошибках")
            }
            OutlinedButton(
                onClick = {
                    val opts = listOf(7, 3, 1, 0)
                    val next = opts[(opts.indexOf(state.patternRecheckIntervalDays) + 1) % opts.size]
                    onSetPatternRecheckDays(next)
                },
                modifier = Modifier.weight(1f),
            ) {
                Text("Узор: ${if (state.patternRecheckIntervalDays <= 0) "выкл" else "${state.patternRecheckIntervalDays}д"}")
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            OutlinedTextField(
                value = syncPortDraft,
                onValueChange = { syncPortDraft = it.filter(Char::isDigit).take(5) },
                label = { Text("Стабильный порт Wi-Fi Sync (LAN)") },
                singleLine = true,
                modifier = Modifier.weight(1f),
            )
            OutlinedButton(
                onClick = {
                    syncPortDraft.toIntOrNull()?.let(onSetSyncServerPort)
                },
            ) {
                Text("Сохранить порт")
            }
        }

        SectionCard(
            title = "Зашифрованный Recovery Bundle (ADAREC01)",
            body = "Экспорт резервной копии профиля и баз данных (AES-256-GCM + PBKDF2 600k + AAD), совместимой с Android. Открытый экспорт ключей отключён.",
        )

        OutlinedButton(
            onClick = { showRecoveryExportDialog = true },
            modifier = Modifier.fillMaxWidth(),
        ) {
            Icon(Icons.Default.FolderOpen, contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text("Экспортировать зашифрованный Recovery Bundle (.adarec)")
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            OutlinedButton(onClick = onRefreshWorkspace, modifier = Modifier.weight(1f)) {
                Text("Обновить runtime")
            }
            OutlinedButton(
                onClick = { onOpenUtility(DesktopUtilityDialog.AddContact) },
                modifier = Modifier.weight(1f),
            ) {
                Text("Импорт контакта")
            }
        }

        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            OutlinedButton(onClick = onOpenDataDirectory, modifier = Modifier.weight(1f)) {
                Icon(Icons.Default.FolderOpen, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Открыть data dir")
            }
            OutlinedButton(onClick = onOpenLogFile, modifier = Modifier.weight(1f)) {
                Icon(Icons.Default.Refresh, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Открыть log")
            }
        }

        SectionCard(
            title = "About",
            body = buildString {
                append("Compose Desktop + native ada_core backend.")
                append("\nLast route: ")
                append(state.bridgeStatus?.lastRoute ?: "нет данных")
                append("\nRealtime calls: ")
                append(if (state.bridgeStatus?.capabilities?.realtimeCalls == true) "доступны" else "недоступны")
            },
        )

        if (state.runtimeMetricsJson.isNotBlank() && state.runtimeMetricsJson != "{}") {
            SectionCard(
                title = "Runtime metrics JSON",
                body = state.runtimeMetricsJson,
            )
        }

        if (showRecoveryExportDialog) {
            EncryptedRecoveryExportDialog(
                onDismiss = { showRecoveryExportDialog = false },
                onExport = onExportRecoveryBundle,
            )
        }

        pinDialogMode?.let { mode ->
            PinManagementDialog(
                mode = mode,
                anchorBackend = state.pinAnchorBackend,
                onDismiss = { pinDialogMode = null },
                onSetPinBundle = onSetPinBundle,
                onChangePinBundle = onChangePinBundle,
                onDisablePin = onDisablePin,
            )
        }

        OutlinedButton(
            onClick = { showLogoutConfirm = true },
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text("Выйти из профиля", color = MaterialTheme.colorScheme.error)
        }

        TextButton(
            onClick = onSelectChats,
            modifier = Modifier.align(Alignment.End),
        ) {
            Text("Вернуться к чатам")
        }

        if (showLogoutConfirm) {
            AlertDialog(
                onDismissRequest = { showLogoutConfirm = false },
                title = { Text("Выйти из профиля?") },
                text = { Text("Данные останутся на устройстве. Для входа понадобится рисунок или PIN.") },
                confirmButton = {
                    TextButton(onClick = { showLogoutConfirm = false; onLogout() }) {
                        Text("Выйти", color = MaterialTheme.colorScheme.error)
                    }
                },
                dismissButton = {
                    TextButton(onClick = { showLogoutConfirm = false }) { Text("Отмена") }
                },
            )
        }
    }
}

@Composable
private fun PinManagementDialog(
    mode: PinDialogMode,
    anchorBackend: String,
    onDismiss: () -> Unit,
    onSetPinBundle: suspend (String, String?, String?, Boolean, Boolean) -> String?,
    onChangePinBundle: suspend (String, String, String?, String?, Boolean, Boolean) -> String?,
    onDisablePin: suspend (String) -> String?,
) {
    val scope = rememberCoroutineScope()
    var currentPin by remember { mutableStateOf("") }
    var newPin by remember { mutableStateOf("") }
    var confirmPin by remember { mutableStateOf("") }
    var cleanPin by remember { mutableStateOf("") }
    var killPin by remember { mutableStateOf("") }
    var sessionOnly by remember { mutableStateOf(false) }
    var allowAlpha by remember { mutableStateOf(false) }
    var allowWeak4 by remember { mutableStateOf(false) }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var saving by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!saving) onDismiss() },
        title = {
            Text(
                when (mode) {
                    PinDialogMode.Set -> "Настроить PIN v2 (ADPV3)"
                    PinDialogMode.Change -> "Изменить PIN v2 (ADPV3)"
                    PinDialogMode.Disable -> "Отключить PIN"
                },
            )
        },
        text = {
            Column(
                modifier = Modifier
                    .widthIn(max = 460.dp)
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = when (mode) {
                        PinDialogMode.Set -> "Рекомендуется 6–12 цифр или буквенно-цифровой пароль (от 6 символов). Все 3 слота (Real/Clean/Kill) одинакового размера."
                        PinDialogMode.Change -> "Подтвердите текущий PIN и задайте новую конфигурацию ADPV3."
                        PinDialogMode.Disable -> "Подтвердите текущий PIN для отключения быстрого входа."
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (anchorBackend == "dpapi_entropy" && mode != PinDialogMode.Disable) {
                    SupportStrip(
                        text = "TPM 2.0 не обнаружен: используется DPAPI + энтропия. Вы можете включить «Сессионный PIN» (0 секретов на диске).",
                        isError = false,
                    )
                }

                if (mode != PinDialogMode.Set) {
                    PinDigitsField(
                        value = currentPin,
                        label = "Текущий PIN / пароль",
                        alphanumeric = true,
                        onValueChange = { currentPin = it; errorMessage = null },
                        imeAction = if (mode == PinDialogMode.Disable) ImeAction.Done else ImeAction.Next,
                    )
                }

                if (mode != PinDialogMode.Disable) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = allowAlpha, onCheckedChange = { allowAlpha = it })
                        Text("Буквенно-цифровой пароль", style = MaterialTheme.typography.bodySmall)
                    }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = sessionOnly, onCheckedChange = { sessionOnly = it })
                        Text(
                            "Сессионный PIN до перезагрузки ПК (Zero-Secret-At-Rest)",
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                    if (!allowAlpha) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = allowWeak4, onCheckedChange = { allowWeak4 = it })
                            Text(
                                "Разрешить слабый 4–5 значный PIN (не рекомендуется)",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.error,
                            )
                        }
                    }

                    PinDigitsField(
                        value = newPin,
                        label = if (allowAlpha) "Основной пароль (от 6 симв.)" else "Основной PIN (6–12 цифр)",
                        alphanumeric = allowAlpha,
                        onValueChange = { newPin = it; errorMessage = null },
                        imeAction = ImeAction.Next,
                    )
                    PinDigitsField(
                        value = confirmPin,
                        label = "Повторите основной PIN",
                        alphanumeric = allowAlpha,
                        onValueChange = { confirmPin = it; errorMessage = null },
                        imeAction = ImeAction.Next,
                    )
                    PinDigitsField(
                        value = cleanPin,
                        label = "Clean PIN — пустой режим (необязательно)",
                        alphanumeric = allowAlpha,
                        onValueChange = { cleanPin = it; errorMessage = null },
                        imeAction = ImeAction.Next,
                    )
                    PinDigitsField(
                        value = killPin,
                        label = "Kill PIN — полное удаление (необязательно)",
                        alphanumeric = allowAlpha,
                        onValueChange = { killPin = it; errorMessage = null },
                        imeAction = ImeAction.Done,
                    )
                }

                if (!errorMessage.isNullOrBlank()) {
                    Text(
                        text = errorMessage.orEmpty(),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = !saving,
                onClick = {
                    if (saving) return@TextButton
                    scope.launch {
                        val result = when (mode) {
                            PinDialogMode.Set -> {
                                when {
                                    newPin.trim().length < 4 -> "Слишком короткий PIN"
                                    confirmPin != newPin -> "PIN-коды не совпадают"
                                    else -> {
                                        saving = true
                                        onSetPinBundle(
                                            newPin,
                                            cleanPin.takeIf { it.isNotBlank() },
                                            killPin.takeIf { it.isNotBlank() },
                                            sessionOnly,
                                            allowWeak4 && !allowAlpha,
                                        )
                                    }
                                }
                            }

                            PinDialogMode.Change -> {
                                when {
                                    currentPin.trim().length < 4 -> "Введите текущий PIN"
                                    newPin.trim().length < 4 -> "Слишком короткий новый PIN"
                                    confirmPin != newPin -> "PIN-коды не совпадают"
                                    else -> {
                                        saving = true
                                        onChangePinBundle(
                                            currentPin,
                                            newPin,
                                            cleanPin.takeIf { it.isNotBlank() },
                                            killPin.takeIf { it.isNotBlank() },
                                            sessionOnly,
                                            allowWeak4 && !allowAlpha,
                                        )
                                    }
                                }
                            }

                            PinDialogMode.Disable -> {
                                if (currentPin.trim().length < 4) {
                                    "Введите текущий PIN"
                                } else {
                                    saving = true
                                    onDisablePin(currentPin)
                                }
                            }
                        }

                        saving = false
                        if (result == null) {
                            onDismiss()
                        } else {
                            errorMessage = result
                        }
                    }
                },
            ) {
                Text(
                    when {
                        saving -> "Калибровка Argon2id…"
                        mode == PinDialogMode.Disable -> "Отключить"
                        else -> "Сохранить"
                    },
                )
            }
        },
        dismissButton = {
            TextButton(enabled = !saving, onClick = onDismiss) {
                Text("Отмена")
            }
        },
    )
}

@Composable
private fun PinDigitsField(
    value: String,
    label: String,
    alphanumeric: Boolean = false,
    onValueChange: (String) -> Unit,
    imeAction: ImeAction,
) {
    OutlinedTextField(
        value = value,
        onValueChange = { updated ->
            val filtered = if (alphanumeric) updated.take(64) else updated.filter(Char::isDigit).take(12)
            onValueChange(filtered)
        },
        modifier = Modifier.fillMaxWidth(),
        label = { Text(label) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(
            keyboardType = if (alphanumeric) KeyboardType.Password else KeyboardType.NumberPassword,
            imeAction = imeAction,
        ),
        visualTransformation = PasswordVisualTransformation(),
    )
}

@Composable
private fun SectionCard(
    title: String,
    body: String,
) {
    val desktopColors = LocalDesktopColors.current
    Surface(
        shape = RoundedCornerShape(14.dp),
        color = desktopColors.cardSurface,
        border = BorderStroke(1.dp, desktopColors.hairline),
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Text(
                text = title,
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = body,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

@Composable
private fun IncomingCallCard(
    incoming: DesktopIncomingCall,
    onAnswerIncomingCall: () -> Unit,
    onDeclineIncomingCall: () -> Unit,
) {
    val canAnswer = incoming.offerSdp.isNotBlank()
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.88f),
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                text = when {
                    incoming.groupId != null && incoming.hasVideo -> "Входящий групповой видеозвонок"
                    incoming.groupId != null -> "Входящий групповой звонок"
                    incoming.hasVideo -> "Входящий видеозвонок"
                    else -> "Входящий звонок"
                },
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.SemiBold,
            )
            Text(
                text = incoming.displayName,
                style = MaterialTheme.typography.bodyMedium,
            )
            Text(
                text = if (canAnswer) {
                    "Desktop media engine готов. Вызов можно принять или отклонить."
                } else {
                    "Вызов без SDP offer — можно только отклонить."
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onPrimaryContainer,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (canAnswer) {
                    TextButton(onClick = onAnswerIncomingCall) {
                        Text("Ответить")
                    }
                }
                TextButton(onClick = onDeclineIncomingCall) {
                    Text("Отклонить")
                }
            }
        }
    }
}

@Composable
private fun ActiveCallCard(
    activeCall: DesktopActiveCall,
    usesThirdPartyTurn: Boolean = false,
    onHangupActiveCall: (String, String) -> Unit,
    onHangupGroupCall: (String) -> Unit,
) {
    val routeBadge = when {
        activeCall.mediaRoute == "direct_p2p" -> "⚡ Прямой P2P"
        usesThirdPartyTurn -> "🌐 Сторонний TURN"
        else -> "🛡️ Реле"
    }
    Surface(
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.82f),
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = activeCall.displayName,
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                )
                Surface(
                    shape = RoundedCornerShape(999.dp),
                    color = MaterialTheme.colorScheme.secondaryContainer,
                ) {
                    Text(
                        text = routeBadge,
                        style = MaterialTheme.typography.labelSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = MaterialTheme.colorScheme.onSecondaryContainer,
                        modifier = Modifier.padding(horizontal = 8.dp, vertical = 3.dp),
                    )
                }
            }
            Text(
                text = buildString {
                    append(callRuntimeStateLabel(activeCall.state))
                    append(" • ")
                    append(if (activeCall.hasVideo) "видео" else "аудио")
                    append(" • ")
                    append(if (activeCall.isOutgoing) "исходящий" else "входящий")
                    if (activeCall.participants.isNotEmpty()) {
                        append(" • участников: ")
                        append(activeCall.participants.size)
                    }
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (activeCall.groupId == null && activeCall.peerId.isNotBlank()) {
                    TextButton(onClick = { onHangupActiveCall(activeCall.callId, activeCall.peerId) }) {
                        Text("Сбросить")
                    }
                    Text(
                        text = "Desktop JVM/WebRTC media engine активен для direct call.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    TextButton(onClick = { onHangupGroupCall(activeCall.callSessionId ?: activeCall.callId) }) {
                        Text("Сбросить")
                    }
                }
            }
        }
    }
}

@Composable
private fun UtilityDialog(
    dialog: DesktopUtilityDialog?,
    state: DesktopSessionUiState,
    onDismiss: () -> Unit,
    onImportContact: (String) -> Boolean,
    onImportContactFromFile: () -> Unit,
    onImportContactFromQrImage: () -> Unit,
    onImportBridgeManifest: (String, String?, String) -> Boolean,
    onPickBridgeManifestFile: (String?) -> Unit,
    onPickBridgeManifestQrImage: (String?) -> Unit,
    onImportCustomBridgeBootstrap: (String, String) -> Boolean,
    onAddBridge: (String) -> Unit,
    onSetBridgeMode: (String) -> Unit,
    onDetectCensorship: () -> Unit,
    onSetConnectionProfile: (String) -> Unit,
    onSetRelayOnly: (Boolean) -> Unit,
    onAddRelayNode: (String) -> Unit,
    onRemoveRelayNode: (String) -> Unit = {},
    onSetUseDefaultRelays: (Boolean) -> Unit = {},
    onSaveTurnSettings: (Boolean, String, String, String) -> Unit = { _, _, _, _ -> },
    onAddTrustedManifestPublisher: (String) -> Unit = {},
    onRemoveTrustedManifestPublisher: (String) -> Unit = {},
    onRefreshWorkspace: () -> Unit,
    onCreateGroup: (String) -> Boolean,
    onProbeSmartNodeInput: (String) -> Unit = {},
    onClearNodeProbeResult: () -> Unit = {},
    onSmartAddNodeInput: (String) -> Boolean = { false },
    onPickSmartNodeQrImage: () -> Unit = {},
    onExportNodeBundleUri: (String, Boolean) -> String = { _, _ -> "" },
) {
    when (dialog) {
        DesktopUtilityDialog.AddContact -> AddContactDialog(
            state = state,
            onDismiss = onDismiss,
            onImportContact = onImportContact,
            onImportContactFromFile = onImportContactFromFile,
            onImportContactFromQrImage = onImportContactFromQrImage,
        )

        DesktopUtilityDialog.MyQr -> MyQrDialog(
            state = state,
            onDismiss = onDismiss,
        )

        DesktopUtilityDialog.Bridge -> BridgeDialog(
            state = state,
            onDismiss = onDismiss,
            onImportBridgeManifest = onImportBridgeManifest,
            onPickBridgeManifestFile = onPickBridgeManifestFile,
            onPickBridgeManifestQrImage = onPickBridgeManifestQrImage,
            onImportCustomBridgeBootstrap = onImportCustomBridgeBootstrap,
            onAddBridge = onAddBridge,
            onSetBridgeMode = onSetBridgeMode,
            onDetectCensorship = onDetectCensorship,
            onSetConnectionProfile = onSetConnectionProfile,
            onSetRelayOnly = onSetRelayOnly,
            onAddRelayNode = onAddRelayNode,
            onRemoveRelayNode = onRemoveRelayNode,
            onSetUseDefaultRelays = onSetUseDefaultRelays,
            onSaveTurnSettings = onSaveTurnSettings,
            onAddTrustedManifestPublisher = onAddTrustedManifestPublisher,
            onRemoveTrustedManifestPublisher = onRemoveTrustedManifestPublisher,
            onRefreshWorkspace = onRefreshWorkspace,
            onProbeSmartNodeInput = onProbeSmartNodeInput,
            onClearNodeProbeResult = onClearNodeProbeResult,
            onSmartAddNodeInput = onSmartAddNodeInput,
            onPickSmartNodeQrImage = onPickSmartNodeQrImage,
            onExportNodeBundleUri = onExportNodeBundleUri,
        )

        DesktopUtilityDialog.CreateGroup -> CreateGroupDialog(
            onDismiss = onDismiss,
            onCreateGroup = onCreateGroup,
        )

        null -> Unit
    }
}

@Composable
private fun CreateGroupDialog(
    onDismiss: () -> Unit,
    onCreateGroup: (String) -> Boolean,
) {
    var groupName by remember { mutableStateOf("") }
    var localError by remember { mutableStateOf<String?>(null) }

    AlertDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            TextButton(
                onClick = {
                    val trimmed = groupName.trim()
                    if (trimmed.isEmpty()) {
                        localError = "Введите название группы"
                    } else {
                        val ok = onCreateGroup(trimmed)
                        if (ok) {
                            onDismiss()
                        } else {
                            localError = "Не удалось создать группу"
                        }
                    }
                },
            ) {
                Text("Создать")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("Отмена")
            }
        },
        title = { Text("Новая группа") },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .widthIn(max = 500.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = "Создание децентрализованной P2P mesh-группы (до 16 участников).",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OutlinedTextField(
                    value = groupName,
                    onValueChange = {
                        groupName = it
                        localError = null
                    },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Название группы") },
                    singleLine = true,
                )
                if (!localError.isNullOrBlank()) {
                    SupportStrip(text = localError!!, isError = true)
                }
            }
        },
    )
}

@Composable
private fun AddContactDialog(
    state: DesktopSessionUiState,
    onDismiss: () -> Unit,
    onImportContact: (String) -> Boolean,
    onImportContactFromFile: () -> Unit,
    onImportContactFromQrImage: () -> Unit,
) {
    var rawInput by remember { mutableStateOf("") }
    var localError by remember { mutableStateOf<String?>(null) }

    AlertDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            TextButton(
                onClick = {
                    val accepted = onImportContact(rawInput)
                    if (accepted) {
                        onDismiss()
                    } else {
                        localError = state.actionMessage ?: "Невалидная contact card или ada:// ссылка."
                    }
                },
            ) {
                Text("Импортировать")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text("Отмена")
            }
        },
        title = { Text("Добавление контакта") },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .widthIn(max = 560.dp),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Text(
                    text = "Вставьте ada:// ссылку, contact card или JSON контакта.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OutlinedTextField(
                    value = rawInput,
                    onValueChange = {
                        rawInput = it
                        localError = null
                    },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Contact payload") },
                    minLines = 4,
                    maxLines = 8,
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    OutlinedButton(
                        onClick = {
                            onImportContactFromFile()
                            onDismiss()
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Icon(Icons.Default.FolderOpen, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("Файл")
                    }
                    OutlinedButton(
                        onClick = {
                            onImportContactFromQrImage()
                            onDismiss()
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Icon(Icons.Default.QrCode, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                        Text("QR image")
                    }
                }
                if (!localError.isNullOrBlank()) {
                    SupportStrip(text = localError!!, isError = true)
                }
            }
        },
    )
}

@Composable
private fun MyQrDialog(
    state: DesktopSessionUiState,
    onDismiss: () -> Unit,
) {
    val clipboard = LocalClipboardManager.current

    AlertDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text("Закрыть")
            }
        },
        title = { Text("Мой QR") },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .widthIn(max = 560.dp)
                    .heightIn(max = 620.dp)
                    .verticalScroll(rememberScrollState()),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (!state.actionMessage.isNullOrBlank()) {
                    SupportStrip(text = state.actionMessage, isError = state.actionMessageIsError)
                }

                if (!state.contactCardJson.isNullOrBlank()) {
                    DesktopQrCode(content = state.contactCardJson, size = 240.dp)
                    Text(
                        text = state.displayName ?: "ADA Messenger",
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = state.peerId?.let(::shortId) ?: "Peer ID недоступен",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Text(
                        text = "Покажите QR другому устройству или скопируйте ссылку.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )

                    state.contactShareLink?.let { link ->
                        SelectionContainer {
                            Text(
                                text = link,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        OutlinedButton(
                            onClick = { clipboard.setText(AnnotatedString(link)) },
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text("Скопировать ada:// ссылку")
                        }
                    }

                    OutlinedButton(
                        onClick = {
                            clipboard.setText(AnnotatedString(state.contactCardJson))
                        },
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Скопировать JSON")
                    }
                } else {
                    Text(
                        text = "Contact card недоступна.",
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
        },
    )
}

/**
 * Stage 2.3: Replaces plaintext IdentityExportDialog with password-encrypted Recovery Bundle (ADAREC01)
 * export compatible with Android `IdentityManager.kt`. Never displays raw secret keys on screen or clipboard.
 */
@Composable
private fun EncryptedRecoveryExportDialog(
    onDismiss: () -> Unit,
    onExport: suspend (String) -> String?,
) {
    val scope = rememberCoroutineScope()
    var password by remember { mutableStateOf("") }
    var confirmPassword by remember { mutableStateOf("") }
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var exporting by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = { if (!exporting) onDismiss() },
        title = { Text("Зашифрованный Recovery Bundle") },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .widthIn(max = 480.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Text(
                    text = "Профиль и базы данных будут упакованы после WAL-чекпоинта и зашифрованы AES-256-GCM (PBKDF2 600 000 итераций + AAD). Совместимо с импортом на Android.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                OutlinedTextField(
                    value = password,
                    onValueChange = { password = it; errorMessage = null },
                    label = { Text("Пароль резервной копии (мин. 8 символов)") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Next),
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = confirmPassword,
                    onValueChange = { confirmPassword = it; errorMessage = null },
                    label = { Text("Повторите пароль") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, imeAction = ImeAction.Done),
                    modifier = Modifier.fillMaxWidth(),
                )
                if (!errorMessage.isNullOrBlank()) {
                    SupportStrip(text = errorMessage!!, isError = true)
                }
            }
        },
        confirmButton = {
            TextButton(
                enabled = !exporting,
                onClick = {
                    if (password.length < 8) {
                        errorMessage = "Пароль должен содержать минимум 8 символов."
                        return@TextButton
                    }
                    if (password != confirmPassword) {
                        errorMessage = "Пароли не совпадают."
                        return@TextButton
                    }
                    scope.launch {
                        exporting = true
                        val err = onExport(password)
                        exporting = false
                        if (err == null) {
                            password = ""
                            confirmPassword = ""
                            onDismiss()
                        } else {
                            errorMessage = err
                        }
                    }
                },
            ) {
                Text(if (exporting) "Шифрование…" else "Выбрать файл и сохранить")
            }
        },
        dismissButton = {
            TextButton(enabled = !exporting, onClick = onDismiss) {
                Text("Отмена")
            }
        },
    )
}

@Composable
private fun BridgeDialog(
    state: DesktopSessionUiState,
    onDismiss: () -> Unit,
    onImportBridgeManifest: (String, String?, String) -> Boolean,
    onPickBridgeManifestFile: (String?) -> Unit,
    onPickBridgeManifestQrImage: (String?) -> Unit,
    onImportCustomBridgeBootstrap: (String, String) -> Boolean,
    onAddBridge: (String) -> Unit,
    onSetBridgeMode: (String) -> Unit,
    onDetectCensorship: () -> Unit,
    onSetConnectionProfile: (String) -> Unit,
    onSetRelayOnly: (Boolean) -> Unit,
    onAddRelayNode: (String) -> Unit,
    onRemoveRelayNode: (String) -> Unit = {},
    onSetUseDefaultRelays: (Boolean) -> Unit = {},
    onSaveTurnSettings: (Boolean, String, String, String) -> Unit = { _, _, _, _ -> },
    onAddTrustedManifestPublisher: (String) -> Unit = {},
    onRemoveTrustedManifestPublisher: (String) -> Unit = {},
    onRefreshWorkspace: () -> Unit,
    onProbeSmartNodeInput: (String) -> Unit = {},
    onClearNodeProbeResult: () -> Unit = {},
    onSmartAddNodeInput: (String) -> Boolean = { false },
    onPickSmartNodeQrImage: () -> Unit = {},
    onExportNodeBundleUri: (String, Boolean) -> String = { _, _ -> "" },
) {
    val clipboard = LocalClipboardManager.current
    var smartNodeInput by remember { mutableStateOf("") }
    var showExportBundleDialog by remember { mutableStateOf(false) }
    var showSelfHostGuide by remember { mutableStateOf(false) }
    var relayUrl by remember { mutableStateOf("") }
    var newPublisherKeyHex by remember { mutableStateOf("") }
    var allowPublicTurn by remember(state.allowPublicTurnFallback) { mutableStateOf(state.allowPublicTurnFallback) }
    var customTurnUrl by remember(state.customTurnUrl) { mutableStateOf(state.customTurnUrl) }
    var customTurnUser by remember(state.customTurnUsername) { mutableStateOf(state.customTurnUsername) }
    var customTurnPass by remember(state.customTurnCredential) { mutableStateOf(state.customTurnCredential) }
    var bridgeManifestInput by remember { mutableStateOf("") }
    var manifestTrustedKey by remember(state.customBootstrapPublicKey) { mutableStateOf(state.customBootstrapPublicKey) }
    var customBootstrapUrl by remember(state.customBootstrapUrl) { mutableStateOf(state.customBootstrapUrl) }
    var customBootstrapKey by remember(state.customBootstrapPublicKey) { mutableStateOf(state.customBootstrapPublicKey) }
    var manualBridgeLine by remember { mutableStateOf("") }

    AlertDialog(
        onDismissRequest = onDismiss,
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text("Закрыть")
            }
        },
        title = { Text("Свои узлы, реле и профили сети") },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .widthIn(max = 620.dp)
                    .heightIn(max = 640.dp)
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                if (!state.actionMessage.isNullOrBlank()) {
                    SupportStrip(text = state.actionMessage, isError = state.actionMessageIsError)
                }

                // ── Unified Author-Independence Nodes & Relays Wizard ────────
                Surface(
                    shape = RoundedCornerShape(14.dp),
                    color = MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.3f),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(
                        modifier = Modifier.padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Text(
                            "Быстрый мастер «Свои узлы и реле»",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.Bold,
                        )
                        Text(
                            "Вставьте любую строку: мост (websocket/obfs4/fronting), https:// DERP-реле, turns:// TURN, манифест, ключ издателя или QR-связку ada://node-bundle.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        OutlinedTextField(
                            value = smartNodeInput,
                            onValueChange = {
                                smartNodeInput = it
                                onClearNodeProbeResult()
                            },
                            label = { Text("Умная вставка (мост / DERP / TURN / ada://node-bundle)") },
                            minLines = 2,
                            maxLines = 4,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        state.lastNodeProbeResult?.let { res ->
                            SupportStrip(
                                text = (if (res.ok) "✅ " else "❌ ") + res.diagnostic,
                                isError = !res.ok,
                            )
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                            OutlinedButton(
                                onClick = { onProbeSmartNodeInput(smartNodeInput) },
                                enabled = smartNodeInput.isNotBlank() && !state.nodeProbeInProgress,
                                modifier = Modifier.weight(1f),
                            ) {
                                if (state.nodeProbeInProgress) {
                                    CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                                } else {
                                    Icon(Icons.Default.NetworkCheck, contentDescription = null, modifier = Modifier.size(16.dp))
                                }
                                Spacer(Modifier.width(6.dp))
                                Text("Проверить")
                            }
                            Button(
                                onClick = {
                                    if (onSmartAddNodeInput(smartNodeInput)) {
                                        smartNodeInput = ""
                                        onClearNodeProbeResult()
                                    }
                                },
                                enabled = smartNodeInput.isNotBlank(),
                                modifier = Modifier.weight(1f),
                            ) {
                                Icon(Icons.Default.Add, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(6.dp))
                                Text("Добавить")
                            }
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                            OutlinedButton(
                                onClick = onPickSmartNodeQrImage,
                                modifier = Modifier.weight(1f),
                            ) {
                                Icon(Icons.Default.QrCode, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(6.dp))
                                Text("QR из файла")
                            }
                            OutlinedButton(
                                onClick = { showExportBundleDialog = true },
                                modifier = Modifier.weight(1f),
                            ) {
                                Icon(Icons.Default.QrCode2, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(6.dp))
                                Text("Экспорт QR-связки")
                            }
                        }
                        TextButton(onClick = { showSelfHostGuide = !showSelfHostGuide }) {
                            Text(if (showSelfHostGuide) "Скрыть памятку по своим узлам" else "Как поднять свой узел за 5 минут")
                        }
                        if (showSelfHostGuide) {
                            Surface(
                                shape = RoundedCornerShape(10.dp),
                                color = MaterialTheme.colorScheme.surface.copy(alpha = 0.7f),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Column(modifier = Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                                    Text("1. VPS-мост (ada-bridge-node):", style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold)
                                    Text(
                                        "cargo run --release --bin ada-bridge-node -- --listen 0.0.0.0:443 --hostname bridge.example.org",
                                        fontFamily = FontFamily.Monospace,
                                        style = MaterialTheme.typography.labelSmall,
                                    )
                                    Text("2. Свой Cloudflare Worker (BYO-аккаунт):", style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold)
                                    Text(
                                        "cd cf-workers && npx wrangler deploy",
                                        fontFamily = FontFamily.Monospace,
                                        style = MaterialTheme.typography.labelSmall,
                                    )
                                    Text(
                                        "3. Свой DERP-реле (https://derp.example.org) и TURN (coturn turns:turn.example.org:5349) — затем экспортируйте QR-связку для друзей и семьи.",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                            }
                        }
                    }
                }

                if (showExportBundleDialog) {
                    var bundleLabel by remember { mutableStateOf("Мои узлы ADA") }
                    var includeTurnCreds by remember { mutableStateOf(false) }
                    val exportedUri = remember(bundleLabel, includeTurnCreds, state.bridgeStatus, state.customRelays, state.customTurnUrl) {
                        onExportNodeBundleUri(bundleLabel, includeTurnCreds)
                    }
                    Surface(
                        shape = RoundedCornerShape(12.dp),
                        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.7f),
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(
                            modifier = Modifier.padding(12.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text("Экспорт QR-связки для друзей", fontWeight = FontWeight.SemiBold)
                                IconButton(onClick = { showExportBundleDialog = false }, modifier = Modifier.size(28.dp)) {
                                    Icon(Icons.Default.Close, contentDescription = "Закрыть", modifier = Modifier.size(16.dp))
                                }
                            }
                            OutlinedTextField(
                                value = bundleLabel,
                                onValueChange = { bundleLabel = it },
                                label = { Text("Название связки") },
                                singleLine = true,
                                modifier = Modifier.fillMaxWidth(),
                            )
                            if (state.customTurnUrl.isNotBlank()) {
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    Text("Включить логин/пароль TURN", style = MaterialTheme.typography.bodySmall)
                                    Switch(checked = includeTurnCreds, onCheckedChange = { includeTurnCreds = it })
                                }
                            }
                            if (exportedUri.isNotBlank()) {
                                DesktopQrCode(content = exportedUri, size = 200.dp)
                                OutlinedButton(
                                    onClick = { clipboard.setText(AnnotatedString(exportedUri)) },
                                    modifier = Modifier.fillMaxWidth(),
                                ) {
                                    Icon(Icons.Default.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                                    Spacer(Modifier.width(6.dp))
                                    Text("Скопировать ссылку ada://node-bundle")
                                }
                            }
                        }
                    }
                }

                ConnectionProfileSelector(
                    currentProfile = state.bridgeStatus?.connectionProfile ?: "auto",
                    onProfileSelected = onSetConnectionProfile,
                )

                BridgeModeSelector(
                    currentMode = state.bridgeStatus?.mode ?: "auto",
                    onModeSelected = onSetBridgeMode,
                )

                RelayOnlyRow(
                    enabled = state.bridgeStatus?.relayOnly == true,
                    onToggle = onSetRelayOnly,
                )

                SectionCard(
                    title = "Censorship",
                    body = "Текущий уровень: ${state.censorshipLevel}",
                )

                OutlinedButton(
                    onClick = onDetectCensorship,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(Icons.Default.Security, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text("Перепроверить censorship level")
                }

                ManifestImportSection(
                    manifestInput = bridgeManifestInput,
                    onManifestInputChange = { bridgeManifestInput = it },
                    trustedKey = manifestTrustedKey,
                    onTrustedKeyChange = { manifestTrustedKey = it },
                    onImportText = {
                        onImportBridgeManifest(
                            bridgeManifestInput,
                            manifestTrustedKey.ifBlank { null },
                            "manual",
                        )
                    },
                    onImportFile = { onPickBridgeManifestFile(manifestTrustedKey.ifBlank { null }) },
                    onImportQrImage = { onPickBridgeManifestQrImage(manifestTrustedKey.ifBlank { null }) },
                )

                CustomBootstrapSection(
                    manifestUrl = customBootstrapUrl,
                    onManifestUrlChange = { customBootstrapUrl = it },
                    trustedKey = customBootstrapKey,
                    onTrustedKeyChange = { customBootstrapKey = it },
                    onImport = { onImportCustomBridgeBootstrap(customBootstrapUrl, customBootstrapKey) },
                )

                HorizontalDivider()

                Text(
                    "Доверенные издатели манифестов (${state.trustedManifestPublishers.size})",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    "Любой издатель (включая встроенный) может быть отозван в один клик. При отзыве его мосты удаляются.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (state.trustedManifestPublishers.isEmpty()) {
                    Text(
                        "Нет доверенных издателей. Добавьте свой или комьюнити Ed25519-ключ ниже.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        state.trustedManifestPublishers.forEach { pub ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(
                                        pub.fingerprint,
                                        style = MaterialTheme.typography.bodySmall,
                                        fontWeight = FontWeight.Medium,
                                    )
                                    Text(
                                        pub.source,
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                TextButton(onClick = { onRemoveTrustedManifestPublisher(pub.keyHex) }) {
                                    Text("Отозвать", color = MaterialTheme.colorScheme.error)
                                }
                            }
                        }
                    }
                }
                OutlinedTextField(
                    value = newPublisherKeyHex,
                    onValueChange = { newPublisherKeyHex = it },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Добавить Ed25519 ключ издателя (64 hex)") },
                    singleLine = true,
                )
                OutlinedButton(
                    onClick = {
                        onAddTrustedManifestPublisher(newPublisherKeyHex)
                        newPublisherKeyHex = ""
                    },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("Добавить доверенного издателя")
                }

                AddBridgeSection(
                    bridgeLine = manualBridgeLine,
                    onBridgeLineChange = { manualBridgeLine = it },
                    onAddBridge = {
                        onAddBridge(manualBridgeLine)
                        manualBridgeLine = ""
                    },
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Стандартные DERP-реле n0", style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.Medium)
                        Text(
                            if (state.customRelays.isEmpty()) "Добавьте своё HTTPS-реле, чтобы отключить n0"
                            else "Отключите для работы только через свои/комьюнити реле",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    Switch(
                        checked = state.useDefaultN0Relays,
                        enabled = state.customRelays.isNotEmpty() || !state.useDefaultN0Relays,
                        onCheckedChange = onSetUseDefaultRelays,
                    )
                }

                if (state.customRelays.isNotEmpty()) {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("Свои DERP-реле:", style = MaterialTheme.typography.labelLarge)
                        state.customRelays.forEach { url ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(url, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                                TextButton(onClick = { onRemoveRelayNode(url) }) {
                                    Text("Удалить")
                                }
                            }
                        }
                    }
                }

                OutlinedTextField(
                    value = relayUrl,
                    onValueChange = { relayUrl = it },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Новое DERP relay URL (https://...)") },
                    placeholder = { Text("https://derp.example.org") },
                    singleLine = true,
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    OutlinedButton(
                        onClick = {
                            onAddRelayNode(relayUrl)
                            relayUrl = ""
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("Добавить relay")
                    }
                    OutlinedButton(
                        onClick = onRefreshWorkspace,
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("Обновить")
                    }
                }

                HorizontalDivider()

                Text("WebRTC TURN (по умолчанию выключен)", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Публичный TURN (для безопасных стран)", style = MaterialTheme.typography.bodyMedium)
                        Text(
                            "⚠️ Раскрывает IP серверам freestun.net / metered.ca",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    }
                    Switch(
                        checked = allowPublicTurn,
                        onCheckedChange = {
                            allowPublicTurn = it
                            onSaveTurnSettings(it, customTurnUrl, customTurnUser, customTurnPass)
                        },
                    )
                }
                OutlinedTextField(
                    value = customTurnUrl,
                    onValueChange = { customTurnUrl = it },
                    modifier = Modifier.fillMaxWidth(),
                    label = { Text("Свой TURN URL (turns:turn.example.org:5349)") },
                    singleLine = true,
                )
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = customTurnUser,
                        onValueChange = { customTurnUser = it },
                        modifier = Modifier.weight(1f),
                        label = { Text("TURN логин") },
                        singleLine = true,
                    )
                    OutlinedTextField(
                        value = customTurnPass,
                        onValueChange = { customTurnPass = it },
                        modifier = Modifier.weight(1f),
                        label = { Text("TURN пароль") },
                        singleLine = true,
                    )
                }
                OutlinedButton(
                    onClick = { onSaveTurnSettings(allowPublicTurn, customTurnUrl, customTurnUser, customTurnPass) },
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text("Сохранить настройки TURN")
                }

                SectionCard(
                    title = "Runtime snapshot",
                    body = bridgeSummaryText(state.bridgeStatus),
                )

                BridgeNodesList(bridges = state.bridgeStatus?.bridges.orEmpty())
            }
        },
    )
}

@Composable
private fun ConnectionProfileSelector(
    currentProfile: String,
    onProfileSelected: (String) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = "Connection profile",
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
        )
        connectionProfileOptions.forEach { option ->
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { onProfileSelected(option.value) },
                shape = RoundedCornerShape(18.dp),
                color = if (currentProfile == option.value) {
                    MaterialTheme.colorScheme.primaryContainer
                } else {
                    MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f)
                },
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    RadioButton(
                        selected = currentProfile == option.value,
                        onClick = { onProfileSelected(option.value) },
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(
                            text = option.label,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = option.description,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun ThemeModeSelector(
    currentThemeMode: ThemeMode,
    onThemeModeSelected: (ThemeMode) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = "Theme mode",
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
        )
        themeModeOptions.forEach { option ->
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { onThemeModeSelected(option.mode) },
                shape = RoundedCornerShape(18.dp),
                color = if (currentThemeMode == option.mode) {
                    MaterialTheme.colorScheme.primaryContainer
                } else {
                    MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f)
                },
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    val icon = when (option.mode) {
                        ThemeMode.SYSTEM -> Icons.Outlined.Palette
                        ThemeMode.LIGHT -> Icons.Outlined.LightMode
                        ThemeMode.DARK -> Icons.Outlined.DarkMode
                    }
                    Icon(icon, contentDescription = null)
                    Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(option.label, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                        Text(option.description, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                    RadioButton(
                        selected = currentThemeMode == option.mode,
                        onClick = { onThemeModeSelected(option.mode) },
                    )
                }
            }
        }
    }
}

@Composable
private fun BridgeModeSelector(
    currentMode: String,
    onModeSelected: (String) -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = "Bridge mode",
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
        )
        bridgeModeOptions.forEach { option ->
            Surface(
                modifier = Modifier
                    .fillMaxWidth()
                    .clickable { onModeSelected(option.value) },
                shape = RoundedCornerShape(18.dp),
                color = if (currentMode == option.value) {
                    MaterialTheme.colorScheme.primaryContainer
                } else {
                    MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f)
                },
            ) {
                Row(
                    modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    RadioButton(
                        selected = currentMode == option.value,
                        onClick = { onModeSelected(option.value) },
                    )
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(option.label, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                        Text(option.description, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
        }
    }
}

@Composable
private fun ManifestImportSection(
    manifestInput: String,
    onManifestInputChange: (String) -> Unit,
    trustedKey: String,
    onTrustedKeyChange: (String) -> Unit,
    onImportText: () -> Boolean,
    onImportFile: () -> Unit,
    onImportQrImage: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text("Bridge manifest import", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        OutlinedTextField(
            value = manifestInput,
            onValueChange = onManifestInputChange,
            modifier = Modifier.fillMaxWidth(),
            label = { Text("Manifest JSON / URL / ada://bridge-manifest") },
            minLines = 4,
            maxLines = 8,
        )
        OutlinedTextField(
            value = trustedKey,
            onValueChange = onTrustedKeyChange,
            modifier = Modifier.fillMaxWidth(),
            label = { Text("Trusted public key (optional)") },
            minLines = 2,
            maxLines = 3,
        )
        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            OutlinedButton(onClick = { onImportText() }, modifier = Modifier.weight(1f), enabled = manifestInput.isNotBlank()) {
                Icon(Icons.Outlined.Link, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Импорт текста")
            }
            OutlinedButton(onClick = onImportFile, modifier = Modifier.weight(1f)) {
                Icon(Icons.Default.FolderOpen, contentDescription = null)
                Spacer(Modifier.width(8.dp))
                Text("Файл")
            }
        }
        OutlinedButton(onClick = onImportQrImage, modifier = Modifier.fillMaxWidth()) {
            Icon(Icons.Default.QrCode, contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text("QR image")
        }
    }
}

@Composable
private fun CustomBootstrapSection(
    manifestUrl: String,
    onManifestUrlChange: (String) -> Unit,
    trustedKey: String,
    onTrustedKeyChange: (String) -> Unit,
    onImport: () -> Boolean,
) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text("Custom bootstrap", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        OutlinedTextField(
            value = manifestUrl,
            onValueChange = onManifestUrlChange,
            modifier = Modifier.fillMaxWidth(),
            label = { Text("Manifest URL") },
            placeholder = { Text("https://example.com/bridge-manifest.json") },
            singleLine = true,
        )
        OutlinedTextField(
            value = trustedKey,
            onValueChange = onTrustedKeyChange,
            modifier = Modifier.fillMaxWidth(),
            label = { Text("Trusted public key") },
            minLines = 2,
            maxLines = 3,
        )
        OutlinedButton(onClick = { onImport() }, modifier = Modifier.fillMaxWidth(), enabled = manifestUrl.isNotBlank()) {
            Icon(Icons.Outlined.Link, contentDescription = null)
            Spacer(Modifier.width(8.dp))
            Text("Импортировать bootstrap")
        }
    }
}

@Composable
private fun AddBridgeSection(
    bridgeLine: String,
    onBridgeLineChange: (String) -> Unit,
    onAddBridge: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text("Manual bridge line", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
        OutlinedTextField(
            value = bridgeLine,
            onValueChange = onBridgeLineChange,
            modifier = Modifier.fillMaxWidth(),
            label = { Text("Bridge line") },
            minLines = 2,
            maxLines = 4,
        )
        OutlinedButton(onClick = onAddBridge, modifier = Modifier.fillMaxWidth(), enabled = bridgeLine.isNotBlank()) {
            Text("Добавить bridge")
        }
    }
}

@Composable
private fun RelayOnlyRow(
    enabled: Boolean,
    onToggle: (Boolean) -> Unit,
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(14.dp),
        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = "Relay-only routing",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = "Использовать relay-канал вместо прямого маршрута.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Switch(checked = enabled, onCheckedChange = onToggle)
        }
    }
}

@Composable
private fun BridgeNodesList(bridges: List<com.ada.messenger.desktop.model.DesktopBridgeNode>) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = "Configured relays",
            style = MaterialTheme.typography.titleMedium,
            fontWeight = FontWeight.SemiBold,
        )
        if (bridges.isEmpty()) {
            Text(
                text = "Список relays пока пуст.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        } else {
            bridges.forEach { bridge ->
                Surface(
                    shape = RoundedCornerShape(14.dp),
                    color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f),
                ) {
                    Column(
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                        verticalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Text(
                            text = bridge.address,
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.SemiBold,
                        )
                        Text(
                            text = buildString {
                                append(if (bridge.protocol.isBlank()) "protocol unknown" else bridge.protocol)
                                append(" · ")
                                append(if (bridge.reachable) "reachable" else "unreachable")
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun CallHistoryRow(entry: DesktopCallLogEntry) {
    Surface(
        shape = RoundedCornerShape(14.dp),
        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.72f),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 12.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = entry.displayName.ifBlank { shortId(entry.peerId) },
                    modifier = Modifier.weight(1f),
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = formatTimestamp(entry.startedAtMs),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Text(
                text = buildString {
                    append(callDirectionLabel(entry.direction, entry.hasVideo))
                    append(" · ")
                    append(callReasonLabel(entry.reason))
                    append(" · ")
                    append(formatDuration(entry.durationSecs))
                },
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (entry.callId.isNotBlank()) {
                Text(
                    text = "Call ID: ${shortId(entry.callId)}",
                    style = MaterialTheme.typography.labelSmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun EmptyPane(
    title: String,
    body: String,
    modifier: Modifier = Modifier.fillMaxSize(),
) {
    val desktopColors = LocalDesktopColors.current
    Box(
        modifier = modifier,
        contentAlignment = Alignment.Center,
    ) {
        Column(
            modifier = Modifier.widthIn(max = 380.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Surface(
                shape = RoundedCornerShape(18.dp),
                color = desktopColors.cardSurface,
                border = BorderStroke(1.dp, desktopColors.hairline),
                modifier = Modifier.size(56.dp),
            ) {
                Box(contentAlignment = Alignment.Center) {
                    Icon(
                        imageVector = Icons.Outlined.Forum,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                        modifier = Modifier.size(24.dp),
                    )
                }
            }
            Text(
                text = title,
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
                textAlign = TextAlign.Center,
            )
            Text(
                text = body,
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )
        }
    }
}

private data class ConnectionProfileOption(
    val value: String,
    val label: String,
    val description: String,
)

private data class ThemeModeOption(
    val mode: ThemeMode,
    val label: String,
    val description: String,
)

private data class BridgeModeOption(
    val value: String,
    val label: String,
    val description: String,
)

private val connectionProfileOptions = listOf(
    ConnectionProfileOption("auto", "Auto", "Баланс между прямым iroh, bridge и fallback маршрутами."),
    ConnectionProfileOption("normal", "Normal", "Ставка на прямую связность без агрессивной экономии."),
    ConnectionProfileOption("mobile_saver", "Mobile Saver", "Более щадящий профиль для ограниченной сети и батареи."),
    ConnectionProfileOption("censored_light", "Censored Light", "Умеренная обфускация для частично враждебной сети."),
    ConnectionProfileOption("censored_heavy", "Censored Heavy", "Максимальный упор на bridge/censorship-resilient маршрут."),
    ConnectionProfileOption("allowlist_only", "Allowlist Only", "Только разрешённые/HTTPS-подобные transport пути."),
    ConnectionProfileOption("incident_safe", "Incident Safe", "Аварийный консервативный профиль на случай деградации сети."),
)

private val themeModeOptions = listOf(
    ThemeModeOption(ThemeMode.SYSTEM, "System", "Следовать системной теме Windows/Compose Desktop."),
    ThemeModeOption(ThemeMode.LIGHT, "Light", "Принудительно использовать светлую палитру ADA Desktop."),
    ThemeModeOption(ThemeMode.DARK, "Dark", "Принудительно использовать тёмную палитру ADA Desktop."),
)

private val bridgeModeOptions = listOf(
    BridgeModeOption("auto", "Auto", "Автовыбор уровня маскировки и транспорта."),
    BridgeModeOption("none", "None", "Без дополнительной обфускации поверх базового транспорта."),
    BridgeModeOption("padding", "Padding", "Добавлять padding для маскировки размера пакетов."),
    BridgeModeOption("shaping", "Shaping", "Сглаживать traffic profile под обычный HTTPS-like поток."),
    BridgeModeOption("websocket", "WebSocket", "Предпочитать WebSocket-compatible bridge delivery."),
    BridgeModeOption("fronting", "Fronting", "Использовать domain-fronting oriented bridge path."),
)

private fun bridgeSummaryText(status: DesktopBridgeStatus?): String {
    if (status == null) {
        return "Bridge snapshot ещё не получен от native core."
    }

    return buildString {
        append("Mode: ")
        append(status.mode)
        append("\nConnection profile: ")
        append(profileLabel(status.connectionProfile))
        append("\nWorking route: ")
        append(if (status.hasWorking) "есть" else "нет")
        append("\nIroh ready: ")
        append(if (status.irohReady) "да" else "нет")
        append("\nTransport stack: ")
        append(status.transportStack)
        append("\nRelay-only scope: ")
        append(status.relayOnlyScope)
        append("\nListener route: ")
        append(status.bridgeListenerRoute ?: "нет")
        append("\nBridges: ")
        append(status.bridges.size)
        append("\nManifest source: ")
        append(status.manifestSource ?: "нет")
    }
}

private fun profileLabel(profile: String): String =
    connectionProfileOptions.firstOrNull { it.value == profile }?.label ?: "Auto"

private fun themeModeLabel(themeMode: ThemeMode): String =
    themeModeOptions.firstOrNull { it.mode == themeMode }?.label ?: "System"

private fun callDirectionLabel(direction: String, hasVideo: Boolean): String = when (direction) {
    "outgoing" -> if (hasVideo) "Исходящий видеозвонок" else "Исходящий звонок"
    else -> if (hasVideo) "Входящий видеозвонок" else "Входящий звонок"
}

private fun callRuntimeStateLabel(state: String): String = when (state) {
    "Ringing" -> "Дозвон"
    "IncomingRinging" -> "Входящий вызов"
    "Connecting" -> "Соединение"
    "Active" -> "Активен"
    "Ended" -> "Завершён"
    "Failed" -> "Ошибка"
    else -> state
}

private fun callReasonLabel(reason: String): String = when (reason) {
    "rejected" -> "Отклонён"
    "timeout" -> "Таймаут"
    "missed" -> "Пропущен"
    else -> "Завершён"
}

private fun formatDuration(durationSecs: Long): String {
    if (durationSecs <= 0L) return "0 с"
    val minutes = durationSecs / 60L
    val seconds = durationSecs % 60L
    return if (minutes > 0L) {
        minutes.toString() + " мин " + seconds.toString() + " с"
    } else {
        seconds.toString() + " с"
    }
}

private fun shortId(value: String): String =
    if (value.length <= 12) value else value.take(8) + "…" + value.takeLast(4)

private fun formatTimestamp(timestampMs: Long): String = formatLocalTime(timestampMs)

private fun formatFileSize(bytes: Long): String {
    return when {
        bytes < 1024L -> "$bytes B"
        bytes < 1024L * 1024L -> "${bytes / 1024L} KB"
        bytes < 1024L * 1024L * 1024L -> "${bytes / (1024L * 1024L)} MB"
        else -> "${bytes / (1024L * 1024L * 1024L)} GB"
    }
}

@Composable
private fun ContactSecurityDialog(
    security: DesktopContactSecurityInfo,
    displayName: String,
    onDismiss: () -> Unit,
    onMarkVerified: () -> Unit,
    onClearVerified: () -> Unit,
    onAcceptKeyChange: () -> Unit,
    onRejectKeyChange: () -> Unit,
    onSetDirectP2pPolicy: (String) -> Unit,
    onVerifyQrFromImage: suspend () -> String?,
) {
    val clipboard = LocalClipboardManager.current
    val scope = rememberCoroutineScope()
    var qrCheckResult by remember(security.peerId, security.safetyNumber) { mutableStateOf<String?>(null) }
    var copiedNotice by remember { mutableStateOf(false) }

    val cleanDigits = remember(security.safetyNumber) {
        security.safetyNumber.filter { it.isDigit() }
    }
    val groups = remember(security.safetyNumberGroups, cleanDigits) {
        if (security.safetyNumberGroups.isNotEmpty()) {
            security.safetyNumberGroups
        } else {
            cleanDigits.chunked(5)
        }
    }
    val qrPayload = remember(cleanDigits) {
        if (cleanDigits.length == 60) "ada://safety/v2/$cleanDigits" else security.safetyNumber
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        modifier = Modifier.widthIn(min = 420.dp, max = 560.dp),
        title = {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Icon(
                    imageVector = when {
                        security.keyChanged -> Icons.Default.Warning
                        security.verified -> Icons.Default.VerifiedUser
                        else -> Icons.Default.Security
                    },
                    contentDescription = null,
                    tint = when {
                        security.keyChanged -> MaterialTheme.colorScheme.error
                        security.verified -> Color(0xFF4CAF50)
                        else -> MaterialTheme.colorScheme.primary
                    },
                )
                Column {
                    Text("Безопасность: $displayName", style = MaterialTheme.typography.titleMedium)
                    Text(
                        text = shortId(security.peerId),
                        style = MaterialTheme.typography.labelSmall.copy(fontFamily = FontFamily.Monospace),
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(max = 560.dp)
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                // Status chips: Verification, Post-Quantum, IK signature
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Surface(
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(10.dp),
                        color = if (security.verified) Color(0xFF1B5E20).copy(alpha = 0.22f) else MaterialTheme.colorScheme.surfaceVariant,
                    ) {
                        Text(
                            text = if (security.verified) "✓ Подтверждён" else "Не подтверждён",
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = if (security.verified) Color(0xFF4CAF50) else MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
                        )
                    }
                    Surface(
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(10.dp),
                        color = if (security.isPostQuantum) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceVariant,
                    ) {
                        Text(
                            text = if (security.isPostQuantum) "Post-Quantum ML-KEM-1024" else "Классическое E2EE (без PQ)",
                            style = MaterialTheme.typography.labelMedium,
                            fontWeight = FontWeight.SemiBold,
                            color = if (security.isPostQuantum) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.onSurfaceVariant,
                            textAlign = TextAlign.Center,
                            modifier = Modifier.padding(horizontal = 8.dp, vertical = 6.dp),
                        )
                    }
                }

                // Legacy unsigned card warning or authenticated v4 badge
                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                    color = if (security.ikAuthenticated) {
                        Color(0xFF1B5E20).copy(alpha = 0.14f)
                    } else {
                        MaterialTheme.colorScheme.errorContainer
                    },
                ) {
                    Row(
                        modifier = Modifier.padding(10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            imageVector = if (security.ikAuthenticated) Icons.Default.VerifiedUser else Icons.Default.Warning,
                            contentDescription = null,
                            tint = if (security.ikAuthenticated) Color(0xFF4CAF50) else MaterialTheme.colorScheme.onErrorContainer,
                            modifier = Modifier.size(18.dp),
                        )
                        Text(
                            text = if (security.ikAuthenticated) {
                                "Подпись карточки v4 проверена: ключ шифрования привязан к Ed25519 PeerId."
                            } else {
                                "⚠️ Устаревшая карточка без подписи IK (ik_authenticated=false). Обязательно сверьте код безопасности по другому каналу."
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = if (security.ikAuthenticated) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onErrorContainer,
                        )
                    }
                }

                // Pending key change alert card
                if (security.keyChanged) {
                    val pending = security.pending
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        color = MaterialTheme.colorScheme.errorContainer,
                    ) {
                        Column(
                            modifier = Modifier.padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            Text(
                                text = "⚠️ Ожидается подтверждение смены ключа",
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.Bold,
                                color = MaterialTheme.colorScheme.onErrorContainer,
                            )
                            Text(
                                text = if (pending?.ikAuthenticated == true) {
                                    "Новый ключ подписан владельцем (переустановка или новое устройство). При принятии прямой P2P будет сброшен в «только реле», а верификация снята."
                                } else {
                                    "КРИТИЧНО: новый ключ НЕ имеет подписи владельца! Возможна подмена (MITM). Не принимайте без личной проверки."
                                },
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onErrorContainer,
                            )
                            if (!pending?.safetyNumberFormatted.isNullOrBlank()) {
                                SelectionContainer {
                                    Text(
                                        text = "Новый код безопасности:\n${pending?.safetyNumberFormatted}",
                                        style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                                        color = MaterialTheme.colorScheme.onErrorContainer,
                                    )
                                }
                            }
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Button(
                                    onClick = onAcceptKeyChange,
                                    modifier = Modifier.weight(1f),
                                    colors = ButtonDefaults.buttonColors(
                                        containerColor = MaterialTheme.colorScheme.error,
                                        contentColor = MaterialTheme.colorScheme.onError,
                                    ),
                                ) {
                                    Text("Принять новый ключ")
                                }
                                OutlinedButton(
                                    onClick = onRejectKeyChange,
                                    modifier = Modifier.weight(1f),
                                ) {
                                    Text("Отклонить")
                                }
                            }
                        }
                    }
                }

                // QR code & Safety Number 60-digit grid
                Text(
                    text = "Код безопасности (SHA-512 × 5200, привязан к PeerId + IK)",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )

                if (qrPayload.isNotBlank()) {
                    DesktopQrCode(content = qrPayload, size = 196.dp)
                }

                Surface(
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.65f),
                ) {
                    SelectionContainer {
                        Column(
                            modifier = Modifier.fillMaxWidth().padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(6.dp),
                            horizontalAlignment = Alignment.CenterHorizontally,
                        ) {
                            groups.chunked(4).forEach { rowGroups ->
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.SpaceEvenly,
                                ) {
                                    rowGroups.forEach { group ->
                                        Text(
                                            text = group,
                                            style = MaterialTheme.typography.titleMedium.copy(
                                                fontFamily = FontFamily.Monospace,
                                                fontWeight = FontWeight.Bold,
                                                letterSpacing = 1.sp,
                                            ),
                                        )
                                    }
                                }
                            }
                        }
                    }
                }

                // QR verification result banner
                qrCheckResult?.let { result ->
                    val (isOk, msg) = when (result) {
                        "matched" -> true to "✅ QR-код полностью совпал! Контакт отмечен как подтверждённый."
                        "matched_old_while_pending" -> true to "ℹ️ QR-код совпадает со СТАРЫМ ключом (ожидается решение по новому ключу)."
                        "matched_pending" -> true to "✅ QR-код совпадает с НОВЫМ ожидающим ключом! Теперь можно безопасно нажать «Принять новый ключ»."
                        "mismatch" -> false to "🚨 КОД НЕ СОВПАДАЕТ! Возможна атака перехвата (MITM) или вы сверяете другого контакта!"
                        "invalid" -> false to "Выбранный QR не содержит 60-значный код безопасности ADA."
                        "unreadable" -> false to "Не удалось распознать QR-код на выбранном изображении."
                        else -> false to "Ошибка при проверке QR-кода."
                    }
                    Surface(
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(10.dp),
                        color = if (isOk) Color(0xFF1B5E20).copy(alpha = 0.22f) else MaterialTheme.colorScheme.errorContainer,
                    ) {
                        Text(
                            text = msg,
                            style = MaterialTheme.typography.bodySmall,
                            fontWeight = FontWeight.SemiBold,
                            color = if (isOk) Color(0xFF4CAF50) else MaterialTheme.colorScheme.onErrorContainer,
                            modifier = Modifier.padding(10.dp),
                        )
                    }
                }

                // Copy + QR image verification actions
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(
                        onClick = {
                            clipboard.setText(AnnotatedString(security.safetyNumberFormatted.ifBlank { security.safetyNumber }))
                            copiedNotice = true
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Icon(Icons.Default.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(if (copiedNotice) "Скопировано" else "Копировать код", maxLines = 1)
                    }
                    OutlinedButton(
                        onClick = {
                            scope.launch {
                                val res = onVerifyQrFromImage()
                                if (res != null) {
                                    qrCheckResult = res
                                }
                            }
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Icon(Icons.Default.QrCode, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(6.dp))
                        Text("Сверить QR-файл", maxLines = 1)
                    }
                }

                // Manual Verify / Clear Verified toggle
                if (security.verified) {
                    OutlinedButton(
                        onClick = onClearVerified,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text("Снять отметку подтверждения")
                    }
                } else {
                    Button(
                        onClick = onMarkVerified,
                        enabled = !security.keyChanged,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Icon(Icons.Default.VerifiedUser, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(8.dp))
                        Text(
                            if (security.keyChanged) {
                                "Сначала решите смену ключа"
                            } else {
                                "Отметить контакт как подтверждённый"
                            },
                        )
                    }
                }

                HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f))

                // Direct P2P Policy selector
                Column(
                    modifier = Modifier.fillMaxWidth(),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = "Прямой P2P для контакта (защита IP)",
                        style = MaterialTheme.typography.labelLarge,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        text = "По умолчанию весь трафик идёт через реле (IP скрыт). Режим «Звонки и файлы» доступен только для подтверждённого контакта и сбрасывается при смене ключа.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        OutlinedButton(
                            onClick = { onSetDirectP2pPolicy("never") },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(if (security.directP2pPolicy == "never") "• Реле" else "Реле", maxLines = 1)
                        }
                        OutlinedButton(
                            onClick = { onSetDirectP2pPolicy("ask_per_session") },
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(if (security.directP2pPolicy == "ask_per_session") "• Сессия" else "Сессия", maxLines = 1)
                        }
                        OutlinedButton(
                            onClick = { onSetDirectP2pPolicy("always_for_media_and_files") },
                            enabled = security.verified && !security.keyChanged,
                            modifier = Modifier.weight(1f),
                        ) {
                            Text(
                                if (security.directP2pPolicy == "always_for_media_and_files") "• Медиа" else "Медиа",
                                maxLines = 1,
                            )
                        }
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text("Закрыть")
            }
        },
    )
}