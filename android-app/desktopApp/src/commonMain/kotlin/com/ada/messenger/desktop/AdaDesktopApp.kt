package com.ada.messenger.desktop

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import com.ada.messenger.desktop.model.DesktopAuthMode
import com.ada.messenger.desktop.model.DesktopChatMessage
import com.ada.messenger.desktop.model.DesktopSessionUiState
import com.ada.messenger.desktop.ui.components.AdaHexBackground
import com.ada.messenger.desktop.ui.screens.DesktopWorkspaceScreen
import com.ada.messenger.desktop.ui.screens.PinLoginScreen
import com.ada.messenger.desktop.ui.screens.PatternLoginScreen
import com.ada.messenger.desktop.ui.screens.PatternRegistrationScreen
import com.ada.messenger.desktop.ui.screens.SnapshotPatternScreen
import com.ada.messenger.desktop.ui.screens.WifiLinkWaitingScreen
import com.ada.messenger.desktop.ui.theme.ADAMessengerDesktopTheme
import com.ada.messenger.desktop.ui.theme.ThemeMode

@Composable
fun AdaDesktopApp(
    state: DesktopSessionUiState,
    onRegisterFromPattern: (ByteArray, String, String?) -> Unit,
    onLoginWithPattern: (ByteArray) -> Unit,
    onLoginWithPin: (String) -> Unit,
    onUsePatternLogin: () -> Unit,
    onUsePinLogin: () -> Unit,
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
    onAnswerIncomingCall: () -> Unit,
    onDeclineIncomingCall: () -> Unit,
    onHangupActiveCall: (String, String) -> Unit,
    onHangupGroupCall: (String) -> Unit,
    onLogout: () -> Unit,
    onSendAttachment: () -> Unit,
    onSaveFile: (DesktopChatMessage) -> Unit,
    onClearPatternError: () -> Unit,
    onClearSendError: () -> Unit,
    onClearActionMessage: () -> Unit,
    onStartWifiLink: () -> Unit,
    onCancelWifiLink: () -> Unit,
    onSnapshotPatternSet: (ByteArray) -> Unit,
    onNewUser: () -> Unit,
    onCreateGroup: ((String) -> Boolean)? = null,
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
    ADAMessengerDesktopTheme(themeMode = state.themeMode) {
        Surface(
            modifier = Modifier.fillMaxSize(),
            color = MaterialTheme.colorScheme.background,
        ) {
            when {
                state.initialized -> DesktopWorkspaceScreen(
                    state = state,
                    onOpenConversation = onOpenConversation,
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
                    onSetThemeMode = onSetThemeMode,
                    onSetPin = onSetPin,
                    onChangePin = onChangePin,
                    onDisablePin = onDisablePin,
                    onRequestIdentityExportPreview = onRequestIdentityExportPreview,
                    onClearIdentityExportPreview = onClearIdentityExportPreview,
                    onExportIdentityToFile = onExportIdentityToFile,
                    onOpenDataDirectory = onOpenDataDirectory,
                    onOpenLogFile = onOpenLogFile,
                    onRefreshWorkspace = onRefreshWorkspace,
                    onDraftChange = onDraftChange,
                    onSendDraft = onSendDraft,
                    onRenameContact = onRenameContact,
                    onDeleteMessage = onDeleteMessage,
                    onDeleteMessageForEveryone = onDeleteMessageForEveryone,
                    onStartAudioCall = onStartAudioCall,
                    onStartVideoCall = onStartVideoCall,
                    onAnswerIncomingCall = onAnswerIncomingCall,
                    onDeclineIncomingCall = onDeclineIncomingCall,
                    onHangupActiveCall = onHangupActiveCall,
                    onHangupGroupCall = onHangupGroupCall,
                    onLogout = onLogout,
                    onSendAttachment = onSendAttachment,
                    onSaveFile = onSaveFile,
                    onClearSendError = onClearSendError,
                    onClearActionMessage = onClearActionMessage,
                    onCreateGroup = onCreateGroup ?: { false },
                    onRemoveRelayNode = onRemoveRelayNode,
                    onSetUseDefaultRelays = onSetUseDefaultRelays,
                    onSaveTurnSettings = onSaveTurnSettings,
                    onSetPeerDirectP2pPolicy = onSetPeerDirectP2pPolicy,
                    onMarkContactVerified = onMarkContactVerified,
                    onClearContactVerified = onClearContactVerified,
                    onAcceptContactKeyChange = onAcceptContactKeyChange,
                    onRejectContactKeyChange = onRejectContactKeyChange,
                    onVerifySafetyNumberFromQrImage = onVerifySafetyNumberFromQrImage,
                    onAddTrustedManifestPublisher = onAddTrustedManifestPublisher,
                    onRemoveTrustedManifestPublisher = onRemoveTrustedManifestPublisher,
                    onConfirmPendingManifestImport = onConfirmPendingManifestImport,
                    onDismissPendingManifestImport = onDismissPendingManifestImport,
                    onSetPinBundle = onSetPinBundle,
                    onChangePinBundle = onChangePinBundle,
                    onExportRecoveryBundle = onExportRecoveryBundle,
                    onSetAllowScreenshots = onSetAllowScreenshots,
                    onSetLockOnMinimize = onSetLockOnMinimize,
                    onSetSyncServerPort = onSetSyncServerPort,
                    onSetWipeOnMaxPinFailures = onSetWipeOnMaxPinFailures,
                    onSetPatternRecheckDays = onSetPatternRecheckDays,
                    onSetP2pRadioEnabled = onSetP2pRadioEnabled,
                    onStartReply = onStartReply,
                    onStartEdit = onStartEdit,
                    onCancelReplyOrEdit = onCancelReplyOrEdit,
                    onSendReaction = onSendReaction,
                    onSearchConversations = onSearchConversations,
                    onInviteToGroup = onInviteToGroup,
                    onRemoveGroupMember = onRemoveGroupMember,
                    onLeaveGroup = onLeaveGroup,
                    onSetMinimizeToTrayOnClose = onSetMinimizeToTrayOnClose,
                    onSetHideNotificationPreview = onSetHideNotificationPreview,
                    onProbeSmartNodeInput = onProbeSmartNodeInput,
                    onClearNodeProbeResult = onClearNodeProbeResult,
                    onSmartAddNodeInput = onSmartAddNodeInput,
                    onPickSmartNodeQrImage = onPickSmartNodeQrImage,
                    onApplyPendingNodeBundle = onApplyPendingNodeBundle,
                    onDismissPendingNodeBundle = onDismissPendingNodeBundle,
                    onExportNodeBundleUri = onExportNodeBundleUri,
                )

                else -> AdaHexBackground {
                    when {
                        state.authMode == DesktopAuthMode.WifiLinkWaiting -> WifiLinkWaitingScreen(
                            linkUrl = state.wifiLinkUrl,
                            onCancel = onCancelWifiLink,
                        )

                        state.authMode == DesktopAuthMode.SnapshotPatternSetup -> SnapshotPatternScreen(
                            patternLoading = state.patternLoading,
                            patternError = state.patternError,
                            onSetPattern = onSnapshotPatternSet,
                            onCancel = onCancelWifiLink,
                            onClearError = onClearPatternError,
                        )

                        state.authMode == DesktopAuthMode.PinLogin -> PinLoginScreen(
                            storedDisplayName = state.storedDisplayName,
                            patternLoading = state.patternLoading,
                            patternError = state.patternError,
                            isAlphanumericDefault = state.pinAlphanumeric,
                            anchorBackend = state.pinAnchorBackend,
                            lockoutRemainingSec = state.pinLockoutRemainingSec,
                            onLogin = onLoginWithPin,
                            onUsePattern = onUsePatternLogin,
                            onClearError = onClearPatternError,
                            onNewUser = onNewUser,
                        )

                        state.authMode == DesktopAuthMode.PatternLogin -> PatternLoginScreen(
                            storedDisplayName = state.storedDisplayName,
                            canUsePin = state.pinEnabled,
                            patternLoading = state.patternLoading,
                            patternError = state.patternError,
                            onLogin = onLoginWithPattern,
                            onUsePin = onUsePinLogin,
                            onClearError = onClearPatternError,
                            onNewUser = onNewUser,
                        )

                        else -> PatternRegistrationScreen(
                            patternLoading = state.patternLoading,
                            patternError = state.patternError,
                            onRegister = onRegisterFromPattern,
                            onClearError = onClearPatternError,
                            onLinkFromPhone = onStartWifiLink,
                        )
                    }
                }
            }
        }
    }
}
