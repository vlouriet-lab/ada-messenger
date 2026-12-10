package com.ada.messenger.desktop.core

import com.ada.messenger.desktop.model.DesktopAuthMode
import com.ada.messenger.desktop.model.DesktopCallAvailability
import com.ada.messenger.desktop.model.DesktopIncomingCall
import com.ada.messenger.desktop.model.DesktopBridgeStatus
import com.ada.messenger.desktop.model.DesktopChatMessage
import com.ada.messenger.desktop.model.DesktopContactSecurityInfo
import com.ada.messenger.desktop.model.DesktopConversationItem
import com.ada.messenger.desktop.model.DesktopPendingManifestConfirmation
import com.ada.messenger.desktop.model.DesktopSessionUiState
import com.ada.messenger.desktop.model.DesktopTrustedManifestPublisher
import com.ada.messenger.desktop.ui.theme.ThemeMode
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject
import java.net.URI
import java.net.URLDecoder
import java.util.Base64
import java.nio.file.Files
import java.nio.file.Paths
import java.security.MessageDigest

class DesktopSessionController(
    private val identityStore: DesktopIdentityStore = DesktopIdentityStore.default(),
    private val preferencesStore: DesktopPreferencesStore = DesktopPreferencesStore.default(),
) {
    private data class RuntimeSnapshot(
        val contactCardJson: String?,
        val contactShareLink: String?,
        val bridgeStatus: DesktopBridgeStatus?,
        val censorshipLevel: String,
        val metricsJson: String,
        val callAvailability: DesktopCallAvailability?,
        val activeCalls: List<com.ada.messenger.desktop.model.DesktopActiveCall>,
        val callHistory: List<com.ada.messenger.desktop.model.DesktopCallLogEntry>,
    )

    private data class PendingBridgeManifestImport(
        val manifestJson: String? = null,
        val manifestUrl: String? = null,
        val trustedPublicKeyHex: String?,
        val source: String,
        val noticeLabel: String,
        val persistBootstrap: Boolean = false,
    )

    private val preferences = preferencesStore.load()
    private val logFilePath = identityStore.coreDataDir.resolve("ada-desktop.log")
    private val initialPinEnabled = identityStore.isPinEnabled()
    private val initialRecheckDue = initialPinEnabled && identityStore.isPatternRecheckDue(preferences.patternRecheckIntervalDays)

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val _state = MutableStateFlow(
        DesktopSessionUiState(
            authMode = when {
                !identityStore.hasStoredIdentity() -> DesktopAuthMode.Register
                initialPinEnabled && !initialRecheckDue -> DesktopAuthMode.PinLogin
                else -> DesktopAuthMode.PatternLogin
            },
            pinEnabled = initialPinEnabled,
            pinAlphanumeric = identityStore.isAlphanumericPin(),
            pinSessionOnly = identityStore.isSessionPinActive(),
            cleanPinEnabled = identityStore.isCleanPinEnabled(),
            killPinEnabled = identityStore.isKillPinEnabled(),
            pinAnchorBackend = identityStore.anchorBackend,
            pinLockoutRemainingSec = identityStore.pinLockoutRemainingSeconds(),
            pinWasCryptoShredded = identityStore.wasPinCryptoShredded(),
            allowScreenshots = preferences.allowScreenshots,
            lockOnMinimize = preferences.lockOnMinimize,
            syncServerPort = preferences.syncServerPort,
            patternRecheckIntervalDays = preferences.patternRecheckIntervalDays,
            wipeOnMaxPinFailures = preferences.wipeOnMaxPinFailures,
            minimizeToTrayOnClose = preferences.minimizeToTrayOnClose,
            hideNotificationPreview = preferences.hideNotificationPreview,
            themeMode = preferences.themeMode,
            storedDisplayName = identityStore.loadIdentityMeta()?.displayName,
            dataDirPath = identityStore.coreDataDir.toString(),
            logFilePath = logFilePath.toString(),
            customBootstrapUrl = preferences.customManifestUrl,
            customBootstrapPublicKey = preferences.customManifestPublicKey,
        ),
    )
    val state: StateFlow<DesktopSessionUiState> = _state.asStateFlow()
    private val _videoCallState = MutableStateFlow(DesktopVideoCallUiState())
    val videoCallState: StateFlow<DesktopVideoCallUiState> = _videoCallState.asStateFlow()

    @Volatile
    private var core: DesktopAdaCore? = null
    private var webRtcBridge: DesktopWebRtcBridge? = null
    private var radioEngine: DesktopP2pRadioEngine? = null
    private var unlockedPatternCells: ByteArray? = null
    private var pollJob: Job? = null
    private var typingClearJob: Job? = null

    /** Optional hook registered by Main.kt to deliver Windows Tray/Toast notifications. */
    @Volatile
    var onDesktopNotification: ((title: String, body: String) -> Unit)? = null

    // Tracks blob_ref messages that have an available hash for downloading (from BlobAvailable events).
    private data class BlobDownloadInfo(val fromPeerB64: String, val hashHex: String)
    private val blobDownloadMap = mutableMapOf<String, BlobDownloadInfo>() // fileId -> info
    private val completedTransferFileIds = mutableSetOf<String>() // fileId of completed inbound transfers

    init {
        DesktopCallLog.configure(identityStore.coreDataDir)
        val hardened = DesktopAdaCore.windowsHardenProcess()
        DesktopCallLog.info("desktop session controller initialized (heapHardening=$hardened)")
    }

    fun createFromPattern(cells: ByteArray, displayName: String, pin: String? = null) {
        if (_state.value.patternLoading) return
        val trimmedName = displayName.trim()
        val normalizedPin = pin?.trim().orEmpty()
        if (cells.size != 32) {
            setPatternError("Нужно выбрать ровно 16 кубиков")
            return
        }
        if (!DesktopAdaCore.patternValidateRegistration(cells)) {
            setPatternError("Узор слишком простой. Используйте как минимум 3 разных цвета.")
            return
        }
        if (trimmedName.isBlank()) {
            setPatternError("Введите отображаемое имя")
            return
        }
        if (normalizedPin.isNotEmpty()) {
            val check = identityStore.validatePinStrength(normalizedPin, allowLegacy4Digit = false)
            if (!check.valid) {
                setPatternError(check.reason ?: "Слишком простой PIN (минимум 6 цифр или пароль от 6 символов)")
                return
            }
        }


        scope.launch {
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.Register,
                    patternLoading = true,
                    patternError = null,
                    sendError = null,
                )
            }

            try {
                DesktopAdaCore.initTracing(identityStore.coreDataDir.toString())
                val instance = DesktopAdaCore.createFromPattern(
                    cells = cells,
                    displayName = trimmedName,
                    dataDir = identityStore.coreDataDir.toString(),
                    connectionProfile = DEFAULT_DESKTOP_CONNECTION_PROFILE,
                ) ?: run {
                    setPatternError("Не удалось создать профиль. Rust core вернул пустой handle.")
                    return@launch
                }

                val peerId = instance.getPeerId().orEmpty()
                if (peerId.isBlank()) {
                    instance.close()
                    setPatternError("Профиль создан, но peer id не был получен из core.")
                    return@launch
                }

                identityStore.saveIdentityMeta(peerId, trimmedName, DEFAULT_DESKTOP_CONNECTION_PROFILE)
                identityStore.recordPatternVerified()
                DesktopCallLog.info(
                    "desktop profile created; peer=${shortPeerId(peerId)} profile=$DEFAULT_DESKTOP_CONNECTION_PROFILE",
                )
                if (normalizedPin.isNotEmpty()) {
                    identityStore.enablePin(normalizedPin, cells)
                }
                bindCore(instance, trimmedName, peerId, cells)
            } catch (error: Throwable) {
                DesktopCallLog.warn("desktop profile creation failed", error)
                setPatternError(error.message ?: "Не удалось открыть native ada_core runtime.")
            }
        }
    }

    fun loginWithPattern(cells: ByteArray) {
        if (_state.value.patternLoading) return
        if (cells.size != 32) {
            setPatternError("Нужно выбрать ровно 16 кубиков")
            return
        }

        val stored = identityStore.loadIdentityMeta()
        if (stored == null) {
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.Register,
                    pinEnabled = false,
                    storedDisplayName = null,
                    patternError = "Локальный профиль не найден. Создайте новый.",
                )
            }
            return
        }

        scope.launch {
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.PatternLogin,
                    storedDisplayName = stored.displayName,
                    patternLoading = true,
                    patternError = null,
                    sendError = null,
                )
            }

            try {
                val effectiveProfile = preferredDesktopConnectionProfile(stored.connectionProfile)
                DesktopAdaCore.initTracing(identityStore.coreDataDir.toString())
                val instance = DesktopAdaCore.createFromPattern(
                    cells = cells,
                    displayName = stored.displayName,
                    dataDir = identityStore.coreDataDir.toString(),
                    connectionProfile = effectiveProfile,
                ) ?: run {
                    setPatternError("Не удалось открыть локальный профиль.")
                    return@launch
                }

                val derivedPeerId = instance.getPeerId().orEmpty()
                if (derivedPeerId != stored.peerId) {
                    instance.close()
                    setPatternError("Неверный узор. Повторите ещё раз.")
                    return@launch
                }

                if (effectiveProfile != stored.connectionProfile) {
                    identityStore.updateConnectionProfile(effectiveProfile)
                    DesktopCallLog.info(
                        "desktop connection profile migrated on pattern login: ${stored.connectionProfile} -> $effectiveProfile",
                    )
                }

                identityStore.recordPatternVerified()
                bindCore(instance, stored.displayName, derivedPeerId, cells)
            } catch (error: Throwable) {
                DesktopCallLog.warn("desktop pattern login failed", error)
                setPatternError(error.message ?: "Не удалось открыть native ada_core runtime.")
            }
        }
    }

    // ── Wi-Fi link (phone → desktop snapshot sync) ────────────────────────────

    private var wifiLinkServer: WifiLinkServer? = null
    @Volatile private var pendingSnapshotJson: String? = null
    private var syncReceiveServer: SyncReceiveServer? = null

    /**
     * Start the local HTTP server, update state with the QR URL, and transition
     * to [DesktopAuthMode.WifiLinkWaiting].
     *
     * When the phone POSTs the snapshot the server calls back on a background
     * thread.  We transition to [DesktopAuthMode.SnapshotPatternSetup] so the
     * UI can prompt the user to set a pattern that will protect the desktop DB.
     */
    fun startWifiLinkServer() {
        stopWifiLinkServer()

        // Start the persistent sync server first on the configured stable port so we can authenticate it inside pairing v2.
        val syncServer = SyncReceiveServer(
            linkKeyProvider = { core?.getLinkKeyHex() },
            onSyncPush = { linkKeyHex, dataB64 ->
                val c = core
                if (c != null) {
                    val ok = c.handleSyncPush(linkKeyHex, dataB64)
                    if (!ok) DesktopCallLog.warn("SyncReceiveServer: handleSyncPush returned false")
                } else {
                    DesktopCallLog.warn("SyncReceiveServer: push received but core is null")
                }
            },
            onError = { msg -> DesktopCallLog.warn("SyncReceiveServer: $msg") },
            preferredPort = preferencesStore.load().syncServerPort,
        )
        try {
            syncServer.start()
            syncReceiveServer = syncServer
        } catch (e: Exception) {
            DesktopCallLog.warn("SyncReceiveServer start failed", e)
        }

        val server = WifiLinkServer(
            onSnapshotReceived = { snapshotJson ->
                pendingSnapshotJson = snapshotJson
                wifiLinkServer = null
                _state.update {
                    it.copy(
                        wifiLinkUrl = null,
                        wifiLinkActive = false,
                        authMode = DesktopAuthMode.SnapshotPatternSetup,
                        patternError = null,
                    )
                }
            },
            onError = { msg ->
                DesktopCallLog.warn("WifiLinkServer: $msg")
            },
            syncPortProvider = { syncReceiveServer?.port ?: 0 },
        )
        try {
            server.start()
            wifiLinkServer = server
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.WifiLinkWaiting,
                    wifiLinkUrl = server.linkUrl,
                    wifiLinkActive = true,
                    patternError = null,
                )
            }
        } catch (e: Exception) {
            DesktopCallLog.warn("startWifiLinkServer failed", e)
            setPatternError("Не удалось запустить сервер синхронизации: ${e.message}")
        }
    }

    /** Cancel the Wi-Fi link server and return to Register screen. */
    fun stopWifiLinkServer() {
        wifiLinkServer?.stop()
        wifiLinkServer = null
        pendingSnapshotJson = null
        // Stop the sync receive server too — it will be re-started on next pairing attempt
        // or when the core boots from a previously paired identity.
        syncReceiveServer?.stop()
        syncReceiveServer = null
        if (_state.value.authMode == DesktopAuthMode.WifiLinkWaiting ||
            _state.value.authMode == DesktopAuthMode.SnapshotPatternSetup
        ) {
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.Register,
                    wifiLinkUrl = null,
                    wifiLinkActive = false,
                    patternError = null,
                )
            }
        }
    }

    /**
     * Called after the snapshot is received and the user has drawn a pattern.
     *
     * Creates the desktop core from the snapshot, saves identity metadata,
     * and transitions to the main app screen.
     */
    fun createFromSnapshotWithPattern(cells: ByteArray) {
        if (_state.value.patternLoading) return
        if (cells.size != 32) {
            setPatternError("Нужно выбрать ровно 16 кубиков")
            return
        }
        val snapshot = pendingSnapshotJson
        if (snapshot == null) {
            setPatternError("Снапшот аккаунта не найден. Отсканируйте QR заново.")
            return
        }

        scope.launch {
            _state.update { it.copy(patternLoading = true, patternError = null) }
            try {
                // Extract display name from snapshot JSON for the identity store.
                val displayName = try {
                    JSONObject(snapshot)
                        .getJSONObject("identity")
                        .optString("display_name", "Пользователь")
                } catch (_: Exception) {
                    "Пользователь"
                }

                DesktopAdaCore.initTracing(identityStore.coreDataDir.toString())
                val instance = DesktopAdaCore.createFromSnapshot(
                    cells = cells,
                    snapshotJson = snapshot,
                    dataDir = identityStore.coreDataDir.toString(),
                    connectionProfile = DEFAULT_DESKTOP_CONNECTION_PROFILE,
                ) ?: run {
                    setPatternError("Не удалось создать профиль из снапшота.")
                    return@launch
                }

                val peerId = instance.getPeerId().orEmpty()
                if (peerId.isBlank()) {
                    instance.close()
                    setPatternError("Снапшот не содержит действительного идентификатора.")
                    return@launch
                }

                identityStore.saveIdentityMeta(peerId, displayName, DEFAULT_DESKTOP_CONNECTION_PROFILE)
                pendingSnapshotJson = null
                identityStore.recordPatternVerified()
                DesktopCallLog.info("snapshot import complete; peer=${shortPeerId(peerId)}")
                bindCore(instance, displayName, peerId, cells)
            } catch (error: Throwable) {
                DesktopCallLog.warn("createFromSnapshotWithPattern failed", error)
                setPatternError(error.message ?: "Ошибка импорта снапшота.")
            }
        }
    }

    fun loginWithPin(pin: String) {
        if (_state.value.patternLoading) return
        val normalizedPin = pin.trim()
        if (normalizedPin.length < 4) {
            setPatternError("Введите PIN (минимум 6 цифр или пароль от 6 символов)")
            return
        }

        val lockoutRem = identityStore.pinLockoutRemainingSeconds()
        if (lockoutRem > 0L) {
            _state.update {
                it.copy(
                    pinLockoutRemainingSec = lockoutRem,
                    patternError = "Слишком много попыток. Повторите через ${lockoutRem}с.",
                )
            }
            return
        }

        val stored = identityStore.loadIdentityMeta()
        if (stored == null) {
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.Register,
                    pinEnabled = false,
                    storedDisplayName = null,
                    patternError = "Локальный профиль не найден. Создайте новый.",
                )
            }
            return
        }

        scope.launch {
            _state.update { it.copy(patternLoading = true, patternError = null) }
            val checkResult = identityStore.checkPinWithCells(normalizedPin)
            when (checkResult.role) {
                DesktopPinRole.REAL -> {
                    val cells = checkResult.realCells
                    if (cells == null || cells.size != 32) {
                        handleDesktopPinFailure()
                        return@launch
                    }
                    identityStore.resetFailedPinAttempts()
                    _state.update { it.copy(pinLockoutRemainingSec = 0L, patternLoading = false) }
                    loginWithStoredCells(
                        stored = stored,
                        cells = cells,
                        authMode = DesktopAuthMode.PinLogin,
                        invalidCredentialMessage = "Неверный PIN. Попробуйте ещё раз или войдите рисунком.",
                    )
                }

                DesktopPinRole.CLEAN -> {
                    // Stage 2.2: Isolated decoy Clean Mode — NEVER touches real databases on disk!
                    identityStore.resetFailedPinAttempts()
                    enterCleanMode()
                }

                DesktopPinRole.KILL -> {
                    // Stage 2.2: Full irreversible Kill PIN wipe!
                    DesktopCallLog.warn("Desktop Kill PIN triggered — executing full profile wipe")
                    createNewUser()
                }

                DesktopPinRole.NONE -> {
                    handleDesktopPinFailure()
                }
            }
        }
    }

    private fun handleDesktopPinFailure() {
        val delaySec = identityStore.recordFailedPinAttempt()
        val attempts = identityStore.failedPinAttempts()
        val prefs = preferencesStore.load()

        if (prefs.wipeOnMaxPinFailures && attempts >= 10) {
            DesktopCallLog.warn("Desktop PIN brute-force threshold reached (10) — executing full wipe")
            createNewUser()
            return
        }
        if (!prefs.wipeOnMaxPinFailures && attempts >= 6) {
            DesktopCallLog.warn("Desktop PIN crypto-shred threshold reached (6) — shredding PIN vault, DB preserved")
            identityStore.cryptoShredPinVault()
            _state.update {
                it.copy(
                    authMode = DesktopAuthMode.PatternLogin,
                    patternLoading = false,
                    pinEnabled = false,
                    pinSessionOnly = false,
                    cleanPinEnabled = false,
                    killPinEnabled = false,
                    pinAnchorBackend = "none",
                    pinLockoutRemainingSec = 0L,
                    pinWasCryptoShredded = true,
                    patternError = "PIN-хранилище и ключ TPM удалены после 6 ошибок. Переписка цела — войдите по рисунку.",
                )
            }
            return
        }
        val msg = if (delaySec > 0L) {
            "Слишком много попыток. Повторите через ${delaySec}с."
        } else {
            "Неверный PIN (попытка $attempts). Попробуйте ещё раз или войдите рисунком."
        }
        _state.update {
            it.copy(
                patternLoading = false,
                pinLockoutRemainingSec = delaySec,
                patternError = msg,
            )
        }
    }

    private fun enterCleanMode() {
        pollJob?.cancel()
        pollJob = null
        clearUnlockedPatternCells()
        webRtcBridge?.dispose()
        webRtcBridge = null
        _videoCallState.value = DesktopVideoCallUiState()
        syncReceiveServer?.stop()
        syncReceiveServer = null
        radioEngine?.stop()
        radioEngine = null
        core?.close()
        core = null
        _state.update { current ->
            DesktopSessionUiState(
                authMode = DesktopAuthMode.PinLogin,
                initialized = true,
                isCleanMode = true,
                displayName = "ADA",
                peerId = null,
                pinEnabled = current.pinEnabled,
                pinAlphanumeric = current.pinAlphanumeric,
                pinSessionOnly = current.pinSessionOnly,
                cleanPinEnabled = current.cleanPinEnabled,
                killPinEnabled = current.killPinEnabled,
                pinAnchorBackend = current.pinAnchorBackend,
                allowScreenshots = current.allowScreenshots,
                lockOnMinimize = current.lockOnMinimize,
                syncServerPort = current.syncServerPort,
                patternRecheckIntervalDays = current.patternRecheckIntervalDays,
                wipeOnMaxPinFailures = current.wipeOnMaxPinFailures,
                themeMode = current.themeMode,
                dataDirPath = current.dataDirPath,
                logFilePath = current.logFilePath,
            )
        }
    }

    fun switchToPatternLogin() {
        val stored = identityStore.loadIdentityMeta()
        _state.update {
            it.copy(
                authMode = if (stored == null) DesktopAuthMode.Register else DesktopAuthMode.PatternLogin,
                storedDisplayName = stored?.displayName,
                patternError = null,
            )
        }
    }

    fun switchToPinLogin() {
        if (!identityStore.hasStoredIdentity() || !identityStore.isPinEnabled()) return
        val prefs = preferencesStore.load()
        if (identityStore.isPatternRecheckDue(prefs.patternRecheckIntervalDays)) {
            setPatternError("Требуется плановая проверка рисунка (раз в ${prefs.patternRecheckIntervalDays} дн.).")
            return
        }
        _state.update {
            it.copy(
                authMode = DesktopAuthMode.PinLogin,
                pinEnabled = true,
                patternError = null,
            )
        }
    }

    suspend fun enablePinBundleFromSession(
        realPin: String,
        cleanPin: String? = null,
        killPin: String? = null,
        sessionOnly: Boolean = false,
        allowLegacy4Digit: Boolean = false,
    ): String? = withContext(Dispatchers.Default) {
        val cells = copyUnlockedPatternCells()
            ?: return@withContext "Нет данных рисунка. Войдите рисунком и повторите."
        try {
            identityStore.enablePinBundle(
                realPin = realPin.trim(),
                patternCells = cells,
                cleanPin = cleanPin?.trim()?.takeIf { it.isNotBlank() },
                killPin = killPin?.trim()?.takeIf { it.isNotBlank() },
                sessionOnly = sessionOnly,
                allowLegacy4Digit = allowLegacy4Digit,
            )
            _state.update {
                it.copy(
                    pinEnabled = true,
                    pinAlphanumeric = identityStore.isAlphanumericPin(),
                    pinSessionOnly = identityStore.isSessionPinActive(),
                    cleanPinEnabled = identityStore.isCleanPinEnabled(),
                    killPinEnabled = identityStore.isKillPinEnabled(),
                    pinAnchorBackend = identityStore.anchorBackend,
                    pinWasCryptoShredded = false,
                )
            }
            val backendNote = when (identityStore.anchorBackend) {
                "tpm2" -> "защищено аппаратным TPM 2.0"
                "session_ram" -> "сессионный PIN в RAM (0 секретов на диске)"
                else -> "DPAPI + энтропия (TPM 2.0 недоступен)"
            }
            setActionMessage("PIN v2 (ADPV3) сохранён: $backendNote.")
            null
        } catch (error: Throwable) {
            error.message ?: "Не удалось сохранить PIN."
        } finally {
            cells.fill(0)
        }
    }

    suspend fun enablePinFromSession(newPin: String): String? =
        enablePinBundleFromSession(realPin = newPin)

    suspend fun changePinFromSession(
        currentPin: String,
        newPin: String,
        cleanPin: String? = null,
        killPin: String? = null,
        sessionOnly: Boolean = false,
        allowLegacy4Digit: Boolean = false,
    ): String? = withContext(Dispatchers.Default) {
        if (!identityStore.isPinEnabled()) {
            return@withContext "PIN ещё не включён."
        }
        val cells = identityStore.decryptCellsWithPin(currentPin.trim())
            ?: return@withContext "Неверный текущий PIN"
        try {
            identityStore.enablePinBundle(
                realPin = newPin.trim(),
                patternCells = cells,
                cleanPin = cleanPin?.trim()?.takeIf { it.isNotBlank() },
                killPin = killPin?.trim()?.takeIf { it.isNotBlank() },
                sessionOnly = sessionOnly,
                allowLegacy4Digit = allowLegacy4Digit,
            )
            _state.update {
                it.copy(
                    pinEnabled = true,
                    pinAlphanumeric = identityStore.isAlphanumericPin(),
                    pinSessionOnly = identityStore.isSessionPinActive(),
                    cleanPinEnabled = identityStore.isCleanPinEnabled(),
                    killPinEnabled = identityStore.isKillPinEnabled(),
                    pinAnchorBackend = identityStore.anchorBackend,
                )
            }
            setActionMessage("PIN v2 (ADPV3) обновлён.")
            null
        } catch (error: Throwable) {
            error.message ?: "Не удалось изменить PIN."
        } finally {
            cells.fill(0)
        }
    }

    suspend fun disablePinFromSession(currentPin: String): String? = withContext(Dispatchers.Default) {
        if (!identityStore.isPinEnabled()) {
            return@withContext "PIN уже отключён."
        }
        val cells = identityStore.decryptCellsWithPin(currentPin.trim())
            ?: return@withContext "Неверный текущий PIN"
        try {
            identityStore.disablePin()
            _state.update {
                it.copy(
                    pinEnabled = false,
                    pinAlphanumeric = false,
                    pinSessionOnly = false,
                    cleanPinEnabled = false,
                    killPinEnabled = false,
                    pinAnchorBackend = "none",
                )
            }
            setActionMessage("PIN отключён. Следующий вход будет через рисунок.")
            null
        } catch (error: Throwable) {
            error.message ?: "Не удалось отключить PIN."
        } finally {
            cells.fill(0)
        }
    }

    fun setAllowScreenshots(enabled: Boolean) {
        val updated = preferencesStore.saveSecuritySettings(allowScreenshots = enabled)
        DesktopAdaCore.windowsSetCaptureProtection(!updated.allowScreenshots)
        _state.update { it.copy(allowScreenshots = updated.allowScreenshots) }
        setActionMessage(
            if (enabled) "Захват экрана разрешён (WDA_NONE)."
            else "Защита от скриншотов и записи экрана включена (WDA_EXCLUDEFROMCAPTURE).",
        )
    }

    fun setLockOnMinimize(enabled: Boolean) {
        val updated = preferencesStore.saveSecuritySettings(lockOnMinimize = enabled)
        _state.update { it.copy(lockOnMinimize = updated.lockOnMinimize) }
        setActionMessage(
            if (enabled) "Автоблокировка при сворачивании окна включена."
            else "Автоблокировка при сворачивании окна отключена.",
        )
    }

    fun setWipeOnMaxPinFailures(enabled: Boolean) {
        val updated = preferencesStore.saveSecuritySettings(wipeOnMaxPinFailures = enabled)
        _state.update { it.copy(wipeOnMaxPinFailures = updated.wipeOnMaxPinFailures) }
    }

    fun setPatternRecheckIntervalDays(days: Int) {
        val updated = preferencesStore.saveSecuritySettings(patternRecheckIntervalDays = days)
        _state.update { it.copy(patternRecheckIntervalDays = updated.patternRecheckIntervalDays) }
    }

    fun setSyncServerPort(port: Int) {
        if (port !in 1024..65535) {
            setActionMessage("Порт синхронизации должен быть от 1024 до 65535.", isError = true)
            return
        }
        val updated = preferencesStore.saveSecuritySettings(syncServerPort = port)
        _state.update { it.copy(syncServerPort = updated.syncServerPort) }
        setActionMessage("Порт сервера синхронизации сохранён: ${updated.syncServerPort} (применится при следующем запуске синка).")
    }

    fun importContactFromText(input: String): Boolean {
        val contactJson = parseContactImportInput(input) ?: run {
            setActionMessage("Невалидная contact card или ada:// ссылка.", isError = true)
            return false
        }

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val contact = parseContactIdentity(contactJson)
            val ok = activeCore.addContactFromJson(contactJson)
            if (ok) {
                val ensuredConversation = contact?.id?.let { peerId ->
                    DesktopConversationItem(
                        id = "d:$peerId",
                        displayName = contact.displayName ?: shortPeerId(peerId),
                        lastMessage = "",
                        lastActivityMs = System.currentTimeMillis(),
                        unreadCount = 0,
                    )
                }
                refreshFromCore(
                    preferredConversationId = contact?.id?.let { "d:$it" },
                    ensuredConversation = ensuredConversation,
                )
                setActionMessage("Контакт добавлен. Direct chat готов.")
            } else {
                setActionMessage(
                    "Не удалось импортировать контакт. Проверьте payload и повторите.",
                    isError = true,
                )
            }
        }

        return true
    }

    fun importContactFromFile(path: String) {
        val text = readTextFile(path)
        if (text == null) {
            setActionMessage("Не удалось прочитать contact payload из файла.", isError = true)
            return
        }
        importContactFromText(text)
    }

    fun importContactFromQrImage(path: String) {
        val text = decodeQrTextFromImage(path)
        if (text == null) {
            setActionMessage("Не удалось распознать QR-код из изображения.", isError = true)
            return
        }
        importContactFromText(text)
    }

    fun createGroup(name: String): Boolean {
        val trimmed = name.trim()
        if (trimmed.isBlank()) {
            setActionMessage("Имя группы не может быть пустым.", isError = true)
            return false
        }
        val activeCore = core
        if (activeCore == null) {
            setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
            return false
        }
        val groupId = activeCore.createGroup(trimmed)
        if (groupId != null) {
            val convId = "g:$groupId"
            val ensuredConversation = DesktopConversationItem(
                id = convId,
                displayName = trimmed,
                lastMessage = "",
                lastActivityMs = System.currentTimeMillis(),
                unreadCount = 0,
            )
            scope.launch {
                refreshFromCore(
                    preferredConversationId = convId,
                    ensuredConversation = ensuredConversation,
                )
            }
            setActionMessage("Группа «$trimmed» успешно создана.")
            return true
        } else {
            setActionMessage("Не удалось создать группу.", isError = true)
            return false
        }
    }

    fun importBridgeManifestFromText(
        input: String,
        trustedPublicKeyHex: String? = null,
        sourceHint: String = "manual",
    ): Boolean {
        val payload = parseBridgeManifestImportInput(input, trustedPublicKeyHex, sourceHint)
        if (payload == null) {
            setActionMessage("Невалидный bridge manifest payload или URL (разрешён только HTTPS).", isError = true)
            return false
        }
        val normalizedInput = input.trim().removePrefix("<").removeSuffix(">").trim()
        val keyHex = payload.trustedPublicKeyHex?.lowercase().orEmpty()
        val knownKeys = _state.value.trustedManifestPublishers.map { it.keyHex.lowercase() }.toSet()
        val isNewKey = keyHex.isNotBlank() && keyHex !in knownKeys
        val requiresExplicitConfirm = normalizedInput.startsWith("ada://bridge-manifest") ||
            sourceHint == "qr-image" ||
            sourceHint == "deeplink" ||
            isNewKey

        if (requiresExplicitConfirm) {
            stageManifestConfirmation(payload, isNewKey)
            return true
        }
        importBridgeManifestPayload(payload)
        return true
    }

    fun importBridgeManifestFromFile(path: String, trustedPublicKeyHex: String? = null) {
        val text = readTextFile(path)
        if (text == null) {
            setActionMessage("Не удалось прочитать bridge manifest из файла.", isError = true)
            return
        }

        val sourceLabel = runCatching { Paths.get(path).fileName?.toString().orEmpty() }.getOrDefault(path)
        importBridgeManifestFromText(
            input = text,
            trustedPublicKeyHex = trustedPublicKeyHex,
            sourceHint = "file:${sourceLabel.ifBlank { "manifest" }}",
        )
    }

    fun importBridgeManifestFromQrImage(path: String, trustedPublicKeyHex: String? = null) {
        val text = decodeQrTextFromImage(path)
        if (text == null) {
            setActionMessage("Не удалось распознать QR bridge manifest из изображения.", isError = true)
            return
        }

        importBridgeManifestFromText(
            input = text,
            trustedPublicKeyHex = trustedPublicKeyHex,
            sourceHint = "qr-image",
        )
    }

    fun importCustomBridgeBootstrap(manifestUrl: String, trustedPublicKeyHex: String): Boolean {
        val normalizedUrl = manifestUrl.trim().removePrefix("<").removeSuffix(">")
        if (!normalizedUrl.startsWith("https://")) {
            setActionMessage("Custom bootstrap должен быть HTTPS URL (http:// запрещён).", isError = true)
            return false
        }

        val normalizedKey = normalizeManifestPublicKeyHex(trustedPublicKeyHex)
        val payload = PendingBridgeManifestImport(
            manifestUrl = normalizedUrl,
            trustedPublicKeyHex = normalizedKey,
            source = normalizedUrl,
            noticeLabel = sourceLabelForManifestUrl(normalizedUrl),
            persistBootstrap = true,
        )
        val knownKeys = _state.value.trustedManifestPublishers.map { it.keyHex.lowercase() }.toSet()
        val isNewKey = !normalizedKey.isNullOrBlank() && normalizedKey.lowercase() !in knownKeys
        if (isNewKey) {
            stageManifestConfirmation(payload, isNewPublisherKey = true)
            return true
        }

        importBridgeManifestPayload(payload)
        return true
    }

    private fun stageManifestConfirmation(payload: PendingBridgeManifestImport, isNewPublisherKey: Boolean) {
        scope.launch {
            val activeCore = core
            val previewJson = if (payload.manifestJson != null && activeCore != null) {
                activeCore.previewBridgeManifestJson(
                    payload.manifestJson,
                    payload.trustedPublicKeyHex.orEmpty(),
                )
            } else {
                null
            }
            val parsedPreview = previewJson?.let { runCatching { JSONObject(it) }.getOrNull() }
            val bridgesArr = parsedPreview?.optJSONArray("bridges")
            val previewBridges = if (bridgesArr != null) {
                (0 until bridgesArr.length()).mapNotNull { i ->
                    val b = bridgesArr.optJSONObject(i) ?: return@mapNotNull null
                    val ep = b.optString("endpoint", "")
                    val tr = b.optString("transport", "")
                    if (ep.isBlank()) null else "$tr • $ep"
                }
            } else {
                emptyList()
            }
            val threshold = parsedPreview?.optInt("threshold", 1) ?: 1
            val sigCount = parsedPreview?.optInt("valid_signatures", 0) ?: 0
            val previewSummary = parsedPreview?.let {
                val version = it.optLong("version", 0L)
                "Версия: $version • Мостов: ${previewBridges.size} • Подписей: $sigCount (порог $threshold)"
            }
            val keyHex = payload.trustedPublicKeyHex
            val fingerprint = keyHex?.take(16)?.chunked(4)?.joinToString(":")

            _state.update { current ->
                current.copy(
                    pendingManifestConfirmation = DesktopPendingManifestConfirmation(
                        sourceLabel = payload.noticeLabel,
                        manifestUrl = payload.manifestUrl,
                        manifestJson = payload.manifestJson,
                        trustedPublicKeyHex = keyHex,
                        keyFingerprint = fingerprint,
                        isNewPublisherKey = isNewPublisherKey,
                        previewBridges = previewBridges,
                        previewSummary = previewSummary,
                        persistBootstrap = payload.persistBootstrap,
                    ),
                )
            }
        }
    }

    fun confirmPendingManifestImport() {
        val pending = _state.value.pendingManifestConfirmation ?: return
        _state.update { it.copy(pendingManifestConfirmation = null) }
        importBridgeManifestPayload(
            PendingBridgeManifestImport(
                manifestJson = pending.manifestJson,
                manifestUrl = pending.manifestUrl,
                trustedPublicKeyHex = pending.trustedPublicKeyHex,
                source = pending.manifestUrl ?: pending.sourceLabel,
                noticeLabel = pending.sourceLabel,
                persistBootstrap = pending.persistBootstrap,
            ),
        )
    }

    fun dismissPendingManifestImport() {
        _state.update { it.copy(pendingManifestConfirmation = null) }
    }

    fun addTrustedManifestPublisher(keyHex: String) {
        val normalized = normalizeManifestPublicKeyHex(keyHex)
        if (normalized.isNullOrBlank()) {
            setActionMessage("Введите Ed25519 публичный ключ издателя (64 hex-символа).", isError = true)
            return
        }
        scope.launch {
            val activeCore = core ?: return@launch
            val result = activeCore.addTrustedManifestPublisherDetailed(normalized)
            if (result.success) {
                refreshFromCore()
                setActionMessage("Издатель манифестов добавлен: ${normalized.take(16)}…")
            } else {
                setActionMessage(formatBridgeFailure(result.error), isError = true)
            }
        }
    }

    fun removeTrustedManifestPublisher(keyHex: String) {
        val normalized = keyHex.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            val result = activeCore.removeTrustedManifestPublisherDetailed(normalized)
            if (result.success) {
                refreshFromCore()
                setActionMessage("Ключ издателя отозван, его мосты удалены.")
            } else {
                setActionMessage(formatBridgeFailure(result.error), isError = true)
            }
        }
    }

    fun addBridge(bridgeLine: String) {
        val normalized = bridgeLine.trim()
        if (normalized.isBlank()) {
            setActionMessage("Введите bridge line.", isError = true)
            return
        }

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val result = activeCore.addBridgeDetailed(normalized)
            if (result.success) {
                refreshFromCore()
                setActionMessage("Bridge добавлен.")
            } else {
                setActionMessage(formatBridgeFailure(result.error), isError = true)
            }
        }
    }

    fun setBridgeMode(modeStr: String) {
        val normalized = modeStr.trim().lowercase()
        if (normalized.isBlank()) {
            setActionMessage("Укажите bridge mode.", isError = true)
            return
        }

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            if (activeCore.setBridgeMode(normalized)) {
                refreshFromCore()
                setActionMessage("Bridge mode обновлён: $normalized")
            } else {
                setActionMessage("Не удалось обновить bridge mode.", isError = true)
            }
        }
    }

    fun detectCensorship() {
        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val level = parseCensorshipLevel(activeCore.detectCensorshipJson())
            _state.update { it.copy(censorshipLevel = level) }
            setActionMessage("Проверка сети завершена: $level")
        }
    }

    fun setThemeMode(themeMode: ThemeMode) {
        preferencesStore.saveThemeMode(themeMode)
        _state.update { it.copy(themeMode = themeMode) }
    }

    fun renameContact(peerId: String, displayName: String) {
        val normalizedPeerId = peerId.trim()
        if (normalizedPeerId.isBlank()) {
            setActionMessage("Не удалось определить контакт для переименования.", isError = true)
            return
        }

        preferencesStore.saveContactAlias(normalizedPeerId, displayName)
        scope.launch {
            refreshFromCore(preferredConversationId = _state.value.activeConversationId)
            setActionMessage(
                if (displayName.trim().isBlank()) {
                    "Локальное имя контакта сброшено."
                } else {
                    "Имя контакта обновлено."
                },
            )
        }
    }

    fun requestAudioCall() {
        val groupId = activeGroupId()
        if (groupId != null) {
            requestGroupAudioCall(groupId)
            return
        }
        if (activeDirectPeerId() == null) {
            setActionMessage("Выберите контакт или группу для звонка.", isError = true)
            return
        }
        if (_state.value.incomingCall != null) {
            setActionMessage("Сначала обработайте входящий звонок в разделе звонков.", isError = true)
            return
        }
        if (_state.value.activeCalls.isNotEmpty()) {
            setActionMessage("Сначала завершите текущий звонок в разделе звонков.", isError = true)
            return
        }
        DesktopCallLog.info("desktop outgoing audio call requested for peer=${shortPeerId(activeDirectPeerId().orEmpty())}")
        startDesktopCall("Голосовой звонок", hasVideo = false)
    }

    fun requestVideoCall() {
        val groupId = activeGroupId()
        if (groupId != null) {
            requestGroupVideoCall(groupId)
            return
        }
        if (activeDirectPeerId() == null) {
            setActionMessage("Выберите контакт или группу для звонка.", isError = true)
            return
        }
        if (_state.value.incomingCall != null) {
            setActionMessage("Сначала обработайте входящий звонок в разделе звонков.", isError = true)
            return
        }
        if (_state.value.activeCalls.isNotEmpty()) {
            setActionMessage("Сначала завершите текущий звонок в разделе звонков.", isError = true)
            return
        }
        DesktopCallLog.info("desktop outgoing video call requested for peer=${shortPeerId(activeDirectPeerId().orEmpty())}")
        startDesktopCall("Видеозвонок", hasVideo = true)
    }

    fun setLocalAudioEnabled(enabled: Boolean) {
        if (!mediaBridge().setLocalAudioEnabled(enabled)) {
            setActionMessage("Локальный микрофон для этого звонка недоступен.", isError = true)
        }
    }

    fun setLocalVideoEnabled(enabled: Boolean) {
        if (!mediaBridge().setLocalVideoEnabled(enabled)) {
            setActionMessage("Локальная камера для этого звонка недоступна.", isError = true)
        }
    }

    fun cycleAudioOutputDevice() {
        if (!mediaBridge().cycleAudioOutputDevice()) {
            setActionMessage("На desktop нет альтернативного audio output для текущего звонка.", isError = true)
        }
    }

    fun cycleAudioInputDevice() {
        if (!mediaBridge().cycleAudioInputDevice()) {
            setActionMessage("На desktop нет альтернативного микрофона для текущего звонка.", isError = true)
        }
    }

    fun cycleVideoDevice() {
        if (!mediaBridge().cycleVideoDevice()) {
            setActionMessage("Переключение камеры на desktop сейчас недоступно.", isError = true)
        }
    }

    fun toggleScreenShare() {
        if (!mediaBridge().toggleScreenShare()) {
            setActionMessage("Screen share на desktop сейчас недоступен для этого звонка.", isError = true)
        }
    }

    fun answerIncomingCall() {
        val incoming = _state.value.incomingCall ?: return

        scope.launch {
            DesktopCallLog.info(
                "desktop answering incoming call id=${incoming.callId} peer=${shortPeerId(incoming.peerId)} video=${incoming.hasVideo}",
            )
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val answerResult = mediaBridge().answerIncomingCall(
                callIdHex = incoming.callId,
                peerIdB64 = incoming.peerId,
                offerSdp = incoming.offerSdp,
                hasVideo = incoming.hasVideo,
            )
            if (answerResult.success) {
                if (incoming.groupId != null && incoming.callSessionId != null) {
                    activeCore.attachCallToGroupRoom(
                        incoming.callId,
                        incoming.groupId,
                        incoming.callSessionId,
                        incoming.hasVideo,
                    )
                }
                _state.update { it.copy(incomingCall = null) }
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                DesktopCallLog.info(
                    "desktop incoming call answered id=${incoming.callId} peer=${shortPeerId(incoming.peerId)} video=${incoming.hasVideo}",
                )
                setActionMessage(
                    if (incoming.hasVideo) {
                        "Видеозвонок с ${incoming.displayName} принят. Desktop media engine активен."
                    } else {
                        "Звонок с ${incoming.displayName} принят. Desktop media engine активен."
                    },
                )
            } else {
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                DesktopCallLog.warn(
                    "desktop incoming call answer failed id=${incoming.callId} peer=${shortPeerId(incoming.peerId)} reason=${answerResult.error}",
                )
                setActionMessage(answerResult.error ?: "Не удалось принять входящий звонок.", isError = true)
            }
        }
    }

    fun requestGroupAudioCall(groupIdHex: String) {
        startDesktopGroupCall(groupIdHex, hasVideo = false)
    }

    fun requestGroupVideoCall(groupIdHex: String) {
        startDesktopGroupCall(groupIdHex, hasVideo = true)
    }

    private fun startDesktopGroupCall(groupIdHex: String, hasVideo: Boolean) {
        val activeCore = core ?: run {
            setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
            return
        }
        scope.launch {
            val availability = parseCallAvailability(activeCore.getCallAvailabilityJson())
            if (availability != null && !availability.available) {
                setActionMessage(availability.detail, isError = true)
                return@launch
            }
            val groupInfo = activeCore.getGroupInfoJson(groupIdHex)
                ?.let { parseGroupInfo(it, contactAliases()) }
            val myPeerId = _state.value.peerId ?: activeCore.getPeerId()
            val remoteMembers = groupInfo?.members
                ?.map { it.peerId }
                ?.filter { it.isNotBlank() && it != myPeerId }
                ?.distinct()
                .orEmpty()
            if (hasVideo && (remoteMembers.size + 1) > 6) {
                setActionMessage("Видеоконференция поддерживает до 6 участников (сетка 2×3).", isError = true)
                return@launch
            }
            val sessionId = activeCore.startGroupCall(groupIdHex, "", hasVideo)
            if (sessionId == null) {
                setActionMessage("Не удалось начать групповой звонок.", isError = true)
                return@launch
            }
            DesktopCallLog.info("desktop started group call group=$groupIdHex session=$sessionId video=$hasVideo members=${remoteMembers.size}")
            var dialed = 0
            for (memberPeerId in remoteMembers.take(5)) {
                val res = mediaBridge().startGroupParticipantCall(
                    groupIdHex = groupIdHex,
                    sessionIdHex = sessionId,
                    peerIdB64 = memberPeerId,
                    hasVideo = hasVideo,
                )
                if (!res.callId.isNullOrBlank()) dialed++
            }
            refreshFromCore()
            setActionMessage(
                if (dialed > 0) {
                    "Групповой звонок начат — вызвано участников: $dialed."
                } else {
                    "Групповой звонок начат. Ожидание участников…"
                },
            )
        }
    }

    fun declineIncomingCall() {
        val incoming = _state.value.incomingCall ?: return

        scope.launch {
            DesktopCallLog.info(
                "desktop decline requested id=${incoming.callId} peer=${shortPeerId(incoming.peerId)}",
            )
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val declineResult = activeCore.declineCallDetailed(incoming.callId, incoming.peerId)
            if (declineResult.success) {
                webRtcBridge?.onCallEnded(callIdHex = incoming.callId, peerIdB64 = incoming.peerId)
                _state.update { it.copy(incomingCall = null) }
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                setActionMessage("Входящий звонок отклонён.")
            } else {
                setActionMessage(declineResult.error ?: "Не удалось отклонить входящий звонок.", isError = true)
            }
        }
    }

    fun hangupActiveCall(callId: String, peerId: String) {
        val normalizedCallId = callId.trim()
        val normalizedPeerId = peerId.trim()
        if (normalizedCallId.isBlank() || normalizedPeerId.isBlank()) {
            setActionMessage("Сброс этого звонка на desktop пока не поддержан.", isError = true)
            return
        }

        scope.launch {
            DesktopCallLog.info("desktop hangup requested id=$normalizedCallId peer=${shortPeerId(normalizedPeerId)}")
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val hangupResult = activeCore.hangupDetailed(normalizedCallId, normalizedPeerId)
            if (hangupResult.success) {
                webRtcBridge?.onCallEnded(callIdHex = normalizedCallId, peerIdB64 = normalizedPeerId)
                _state.update {
                    it.copy(
                        incomingCall = it.incomingCall?.takeUnless { incoming -> incoming.callId == normalizedCallId },
                    )
                }
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                setActionMessage("Звонок сброшен.")
            } else {
                setActionMessage(hangupResult.error ?: "Не удалось сбросить звонок.", isError = true)
            }
        }
    }

    fun hangupGroupCall(sessionId: String) {
        val normalizedSessionId = sessionId.trim()
        if (normalizedSessionId.isBlank()) {
            setActionMessage("Невозможно сбросить групповой звонок: нет session ID.", isError = true)
            return
        }

        scope.launch {
            DesktopCallLog.info("desktop hangup group call room session=$normalizedSessionId")
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val ok = activeCore.hangupGroupCallRoom(normalizedSessionId)
            webRtcBridge?.onCallEnded()
            if (ok) {
                _state.update {
                    it.copy(
                        incomingCall = it.incomingCall?.takeUnless { incoming -> incoming.callSessionId == normalizedSessionId },
                    )
                }
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                setActionMessage("Групповой звонок сброшен.")
            } else {
                setActionMessage("Не удалось сбросить групповой звонок.", isError = true)
            }
        }
    }

    fun sendAttachmentFromPath(path: String) {
        val normalizedPath = path.trim()
        if (normalizedPath.isBlank()) {
            setActionMessage("Файл не выбран.", isError = true)
            return
        }

        val conversationId = _state.value.activeConversationId
        val peerId = activeDirectPeerId()
        if (conversationId == null || peerId == null) {
            setActionMessage("Вложения пока поддерживаются только в direct chat.", isError = true)
            return
        }

        val filePath = runCatching { Paths.get(normalizedPath) }.getOrNull()
        if (filePath == null || !Files.isRegularFile(filePath)) {
            setActionMessage("Не удалось открыть выбранный файл.", isError = true)
            return
        }

        val fileName = filePath.fileName?.toString().orEmpty().trim()
        if (fileName.isBlank()) {
            setActionMessage("У файла нет корректного имени.", isError = true)
            return
        }

        val mimeType = detectMimeType(filePath)
        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val transferId = activeCore.sendFileFromPath(peerId, fileName, mimeType, normalizedPath)
            if (transferId != null) {
                refreshFromCore(preferredConversationId = conversationId)
                setActionMessage("Файл поставлен в отправку: $fileName")
            } else {
                setActionMessage("Не удалось прикрепить файл.", isError = true)
            }
        }
    }

    /** Called after the user picks a save path via dialog. Copies the received file to [destPath]. */
    fun saveFileToPath(message: DesktopChatMessage, destPath: String) {
        if (message.fileId.isBlank()) {
            setActionMessage("Нет данных о файле.", isError = true)
            return
        }
        scope.launch {
            val activeCore = core ?: run {
                setActionMessage("Runtime недоступен.", isError = true)
                return@launch
            }
            // Ensure destination directory exists
            runCatching {
                val parent = Paths.get(destPath).parent
                if (parent != null) Files.createDirectories(parent)
            }
            val ok = when (message.kind) {
                "file" -> activeCore.saveTransferToFile(message.fileId, destPath) != null
                "blob_ref" -> {
                    val info = blobDownloadMap[message.fileId]
                    if (info != null) {
                        activeCore.fetchBlobToFile(info.fromPeerB64, info.hashHex, destPath)
                    } else {
                        setActionMessage("Данные для скачивания устарели. Попросите отправителя повторить.", isError = true)
                        return@launch
                    }
                }
                else -> false
            }
            if (ok) {
                // Remove from downloadable set — for file kind the cache entry is consumed
                if (message.kind == "file") {
                    completedTransferFileIds.remove(message.fileId)
                    _state.update { current ->
                        current.copy(downloadableFileIds = current.downloadableFileIds - message.fileId)
                    }
                }
                setActionMessage("Файл сохранён.")
            } else {
                setActionMessage("Не удалось сохранить файл.", isError = true)
            }
        }
    }

    fun deleteMessage(messageId: String) {
        val normalizedMessageId = messageId.trim()
        if (normalizedMessageId.isBlank()) return

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            if (activeCore.deleteMessage(normalizedMessageId)) {
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                setActionMessage("Сообщение удалено.")
            } else {
                setActionMessage("Не удалось удалить сообщение.", isError = true)
            }
        }
    }

    fun deleteMessageForEveryone(messageId: String) {
        val normalizedMessageId = messageId.trim()
        val peerId = activeDirectPeerId()
        if (normalizedMessageId.isBlank() || peerId == null) {
            setActionMessage("Удаление у всех доступно только в direct chat.", isError = true)
            return
        }

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            if (activeCore.deleteMessageForEveryone(peerId, normalizedMessageId)) {
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                setActionMessage("Сообщение удалено у всех.")
            } else {
                setActionMessage("Не удалось удалить сообщение у всех.", isError = true)
            }
        }
    }

    fun openDataDirectory() {
        if (!openSystemPath(_state.value.dataDirPath)) {
            setActionMessage("Не удалось открыть data directory.", isError = true)
        }
    }

    fun openLogFile() {
        if (!openSystemPath(_state.value.logFilePath)) {
            setActionMessage("Не удалось открыть desktop log файл.", isError = true)
        }
    }

    /**
     * Stage 2.3: Plaintext private-key preview is removed for security.
     * Triggers the encrypted Recovery Bundle export dialog instead.
     */
    fun requestIdentityExportPreview() {
        setActionMessage("Открытый экспорт приватных ключей отключён. Используйте зашифрованный Recovery Bundle (.adarec).")
    }

    fun clearIdentityExportPreview() {
        _state.update { it.copy(identityExportJson = null) }
    }

    fun exportIdentityBackupToFile(path: String) {
        setActionMessage("Для сохранения резервной копии задайте пароль в диалоге Recovery Bundle.", isError = true)
    }

    /**
     * Stage 2.3: Export a password-encrypted `ADAREC01` Recovery Bundle compatible with Android.
     * Flushes & truncates SQLCipher WAL journals via `checkpointDatabases()` before reading DB files.
     */
    suspend fun exportEncryptedRecoveryBundle(path: String, password: String): String? = withContext(Dispatchers.IO) {
        val normalizedPath = path.trim()
        if (normalizedPath.isBlank()) return@withContext "Укажите путь для сохранения файла резервной копии."
        if (password.length < 8) return@withContext "Пароль должен быть не короче 8 символов."

        val activeCore = core ?: return@withContext "Desktop runtime ещё не инициализирован."
        val peerId = _state.value.peerId?.takeIf { it.isNotBlank() }
            ?: activeCore.getPeerId()?.takeIf { it.isNotBlank() }
            ?: return@withContext "Peer ID недоступен."
        val displayName = _state.value.displayName?.takeIf { it.isNotBlank() }
            ?: activeCore.getDisplayName()?.takeIf { it.isNotBlank() }
            ?: "ADA"

        try {
            activeCore.checkpointDatabases()
            DesktopRecoveryBundle.exportEncryptedBundle(
                coreDataDir = identityStore.coreDataDir,
                peerId = peerId,
                displayName = displayName,
                password = password,
                destinationPath = Paths.get(normalizedPath),
            )
            setActionMessage("Зашифрованный Recovery Bundle (ADAREC01) сохранён: $normalizedPath")
            null
        } catch (error: Throwable) {
            DesktopCallLog.warn("exportEncryptedRecoveryBundle failed", error)
            error.message ?: "Не удалось создать зашифрованный Recovery Bundle."
        }
    }

    fun setConnectionProfile(profile: String) {
        val normalized = normalizeConnectionProfile(profile)
        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            if (activeCore.setConnectionProfile(normalized)) {
                identityStore.updateConnectionProfile(normalized)
                refreshFromCore()
                setActionMessage("Профиль сети обновлён: ${formatConnectionProfile(normalized)}")
            } else {
                setActionMessage("Не удалось сменить connection profile.", isError = true)
            }
        }
    }

    fun setRelayOnly(enabled: Boolean) {
        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            if (activeCore.setRelayOnly(enabled)) {
                if (enabled) {
                    stopRadioEngine()
                } else if (preferencesStore.load().p2pRadioEnabled) {
                    ensureRadioEngineRunning(activeCore, relayOnly = false)
                }
                refreshFromCore()
                setActionMessage(
                    if (enabled) {
                        "Relay-only routing включён. Direct iroh и локальный LAN multicast отключены."
                    } else {
                        "Relay-only routing отключён. Автовыбор маршрута восстановлен."
                    },
                )
            } else {
                setActionMessage("Не удалось изменить relay-only режим.", isError = true)
            }
        }
    }

    fun setP2pRadioEnabled(enabled: Boolean) {
        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }
            val isRelayOnly = _state.value.bridgeStatus?.relayOnly == true
            if (enabled && isRelayOnly) {
                preferencesStore.saveP2pRadioEnabled(false)
                stopRadioEngine()
                refreshFromCore()
                setActionMessage(
                    "Нельзя включить локальную радиосеть в режиме Relay-only (LAN multicast раскрывает присутствие в локальной сети).",
                    isError = true,
                )
                return@launch
            }

            preferencesStore.saveP2pRadioEnabled(enabled)
            if (enabled) {
                ensureRadioEngineRunning(activeCore, relayOnly = false)
                setActionMessage("Локальная радиосеть (LAN Multicast) включена.")
            } else {
                stopRadioEngine()
                setActionMessage("Локальная радиосеть (LAN Multicast) отключена.")
            }
            refreshFromCore()
        }
    }

    fun addRelayNode(relayUrl: String) {
        val normalized = relayUrl.trim()
        if (normalized.isBlank()) {
            setActionMessage("Введите relay URL.", isError = true)
            return
        }

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            if (activeCore.addRelayNode(normalized)) {
                refreshFromCore()
                setActionMessage("DERP-реле добавлено: $normalized")
            } else {
                setActionMessage("Не удалось добавить relay URL (нужен https:// домен, без IP/localhost).", isError = true)
            }
        }
    }

    fun removeRelayNode(relayUrl: String) {
        val normalized = relayUrl.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.removeRelayNode(normalized)) {
                refreshFromCore()
                setActionMessage("DERP-реле удалено: $normalized")
            } else {
                setActionMessage("Нельзя удалить последнее реле при отключённых стандартных n0.", isError = true)
            }
        }
    }

    fun setUseDefaultRelays(enabled: Boolean) {
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.setUseDefaultRelays(enabled)) {
                refreshFromCore()
                setActionMessage(
                    if (enabled) "Стандартные DERP-реле n0 включены."
                    else "Стандартные DERP-реле n0 отключены (работа только через свои реле).",
                )
            } else {
                setActionMessage("Сначала добавьте хотя бы одно своё DERP-реле.", isError = true)
            }
        }
    }

    fun saveTurnSettings(
        allowPublicTurnFallback: Boolean,
        customTurnUrl: String,
        customTurnUsername: String,
        customTurnCredential: String,
    ) {
        preferencesStore.saveTurnSettings(
            allowPublicTurnFallback = allowPublicTurnFallback,
            customTurnUrl = customTurnUrl,
            customTurnUsername = customTurnUsername,
            customTurnCredential = customTurnCredential,
        )
        _state.update {
            it.copy(
                allowPublicTurnFallback = allowPublicTurnFallback,
                customTurnUrl = customTurnUrl.trim(),
                customTurnUsername = customTurnUsername.trim(),
                customTurnCredential = customTurnCredential.trim(),
            )
        }
        setActionMessage("Настройки WebRTC TURN сохранены.")
    }

    fun setPeerDirectP2pPolicy(peerId: String, policy: String) {
        val normalized = peerId.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.setPeerDirectP2pPolicy(normalized, policy)) {
                refreshFromCore()
                setActionMessage("Политика прямого P2P обновлена: $policy")
            } else {
                setActionMessage("Не удалось изменить политику P2P (для режима 'Всегда' сначала подтвердите контакт).", isError = true)
            }
        }
    }

    fun markContactVerified(peerId: String) {
        val normalized = peerId.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.markContactVerified(normalized)) {
                refreshFromCore()
                setActionMessage("Контакт отмечен как подтверждённый по коду безопасности.")
            } else {
                setActionMessage(
                    "Не удалось подтвердить контакт (если ключ контакта изменился — сначала примите или отклоните новый ключ).",
                    isError = true,
                )
            }
        }
    }

    fun clearContactVerified(peerId: String) {
        val normalized = peerId.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.clearContactVerified(normalized)) {
                refreshFromCore()
                setActionMessage("Отметка подтверждения снята.")
            } else {
                setActionMessage("Не удалось снять отметку подтверждения.", isError = true)
            }
        }
    }

    fun acceptContactKeyChange(peerId: String) {
        val normalized = peerId.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.acceptContactKeyChange(normalized)) {
                refreshFromCore()
                setActionMessage("Новый ключ контакта принят. Прямой P2P сброшен в режим «только реле» — сверьте код безопасности заново.")
            } else {
                setActionMessage("Не удалось принять смену ключа контакта.", isError = true)
            }
        }
    }

    fun rejectContactKeyChange(peerId: String) {
        val normalized = peerId.trim()
        if (normalized.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.rejectContactKeyChange(normalized)) {
                refreshFromCore()
                setActionMessage("Смена ключа отклонена. Сохранён прежний закреплённый ключ.")
            } else {
                setActionMessage("Не удалось отклонить смену ключа.", isError = true)
            }
        }
    }

    suspend fun verifySafetyNumberFromQrImage(peerId: String, imagePath: String): String =
        withContext(Dispatchers.IO) {
            val activeCore = core ?: return@withContext "error"
            val normalized = peerId.trim()
            if (normalized.isBlank()) return@withContext "error"

            val decoded = decodeQrTextFromImage(imagePath) ?: return@withContext "unreadable"
            val scannedDigits = extractSafetyNumberDigits(decoded)
            if (scannedDigits.length != 60) return@withContext "invalid"

            val security = parseContactSecurity(activeCore.getContactSecurityJson(normalized))
                ?: return@withContext "error"
            val expectedDigits = extractSafetyNumberDigits(security.safetyNumber)
            val pendingDigits = security.pending?.safetyNumber?.let(::extractSafetyNumberDigits).orEmpty()

            val scannedBytes = scannedDigits.toByteArray(Charsets.US_ASCII)
            if (expectedDigits.length == 60 && MessageDigest.isEqual(scannedBytes, expectedDigits.toByteArray(Charsets.US_ASCII))) {
                if (!security.keyChanged) {
                    activeCore.markContactVerified(normalized)
                    refreshFromCore()
                }
                return@withContext if (security.keyChanged) "matched_old_while_pending" else "matched"
            }

            if (pendingDigits.length == 60 && MessageDigest.isEqual(scannedBytes, pendingDigits.toByteArray(Charsets.US_ASCII))) {
                return@withContext "matched_pending"
            }

            "mismatch"
        }

    fun openConversation(conversationId: String) {
        scope.launch {
            core?.markRead(conversationId)
            _state.update {
                it.copy(
                    activeConversationId = conversationId,
                    sendError = null,
                    actionMessage = null,
                    replyToMessage = null,
                    editingMessage = null,
                    activePeerTyping = false,
                )
            }
            refreshFromCore(preferredConversationId = conversationId)
        }
    }

    fun startReply(message: DesktopChatMessage) {
        _state.update { it.copy(replyToMessage = message, editingMessage = null) }
    }

    fun startEdit(message: DesktopChatMessage) {
        if (!message.isMine || message.kind != "text") return
        _state.update { it.copy(editingMessage = message, replyToMessage = null, draft = message.text) }
    }

    fun cancelReplyOrEdit() {
        _state.update { current ->
            current.copy(
                replyToMessage = null,
                editingMessage = null,
                draft = if (current.editingMessage != null) "" else current.draft,
            )
        }
    }

    fun sendReaction(messageId: String, emoji: String) {
        val convId = _state.value.activeConversationId ?: return
        val trimmedEmoji = emoji.trim()
        if (messageId.isBlank() || trimmedEmoji.isEmpty()) return
        scope.launch {
            val activeCore = core ?: return@launch
            val ok = when {
                convId.startsWith("d:") -> activeCore.sendReaction(convId.removePrefix("d:"), messageId, trimmedEmoji)
                convId.startsWith("g:") -> activeCore.sendGroupReaction(convId.removePrefix("g:"), messageId, trimmedEmoji)
                else -> false
            }
            if (ok) {
                refreshFromCore(preferredConversationId = convId)
            } else {
                setActionMessage("Не удалось отправить реакцию.", isError = true)
            }
        }
    }

    fun searchConversations(query: String) {
        val trimmed = query.trim()
        if (trimmed.isEmpty()) {
            _state.update { it.copy(searchResults = null) }
            return
        }
        scope.launch {
            val activeCore = core ?: return@launch
            val results = applyContactAliases(
                parseConversations(activeCore.searchConversationsJson(trimmed)),
                contactAliases(),
            )
            _state.update { it.copy(searchResults = results) }
        }
    }

    fun inviteToGroup(groupIdHex: String, peerIdB64: String) {
        val targetPeer = peerIdB64.trim()
        if (groupIdHex.isBlank() || targetPeer.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.inviteToGroup(groupIdHex, targetPeer)) {
                refreshFromCore(preferredConversationId = "g:$groupIdHex")
                setActionMessage("Приглашение в группу отправлено.")
            } else {
                setActionMessage("Не удалось пригласить участника (проверьте лимит 16 участников и права).", isError = true)
            }
        }
    }

    fun removeGroupMember(groupIdHex: String, peerIdB64: String) {
        val targetPeer = peerIdB64.trim()
        if (groupIdHex.isBlank() || targetPeer.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.removeGroupMember(groupIdHex, targetPeer)) {
                refreshFromCore(preferredConversationId = "g:$groupIdHex")
                setActionMessage("Участник удалён из группы, ключи ротированы.")
            } else {
                setActionMessage("Не удалось удалить участника (требуются права владельца/админа).", isError = true)
            }
        }
    }

    fun leaveGroup(groupIdHex: String) {
        if (groupIdHex.isBlank()) return
        scope.launch {
            val activeCore = core ?: return@launch
            if (activeCore.leaveGroup(groupIdHex)) {
                _state.update { it.copy(activeConversationId = null, activeGroupInfo = null) }
                refreshFromCore(preferredConversationId = null)
                setActionMessage("Вы вышли из группы.")
            } else {
                setActionMessage("Не удалось выйти из группы.", isError = true)
            }
        }
    }

    fun setMinimizeToTrayOnClose(enabled: Boolean) {
        val updated = preferencesStore.saveTrayAndNotificationSettings(minimizeToTrayOnClose = enabled)
        _state.update { it.copy(minimizeToTrayOnClose = updated.minimizeToTrayOnClose) }
    }

    fun setHideNotificationPreview(enabled: Boolean) {
        val updated = preferencesStore.saveTrayAndNotificationSettings(hideNotificationPreview = enabled)
        _state.update { it.copy(hideNotificationPreview = updated.hideNotificationPreview) }
    }

    // ── Stage 5: Self-Hosted Nodes & Relays Onboarding Wizard ─────────────

    fun probeSmartNodeInput(rawInput: String) {
        _state.update { it.copy(nodeProbeInProgress = true, lastNodeProbeResult = null) }
        scope.launch {
            val result = DesktopNodeOnboardingHelper.probeSmartInput(rawInput)
            _state.update { it.copy(nodeProbeInProgress = false, lastNodeProbeResult = result) }
        }
    }

    fun clearNodeProbeResult() {
        _state.update { it.copy(lastNodeProbeResult = null) }
    }

    fun smartAddNodeInput(rawInput: String): Boolean {
        return when (val parsed = DesktopNodeOnboardingHelper.parseSmartInput(rawInput)) {
            is DesktopNodeOnboardingHelper.ParsedNodeInput.Bundle -> {
                _state.update { it.copy(pendingNodeBundle = parsed.bundle) }
                true
            }
            is DesktopNodeOnboardingHelper.ParsedNodeInput.BridgeLine -> {
                addBridge(parsed.normalizedLine)
                true
            }
            is DesktopNodeOnboardingHelper.ParsedNodeInput.DerpRelay -> {
                addRelayNode(parsed.url)
                true
            }
            is DesktopNodeOnboardingHelper.ParsedNodeInput.TurnServer -> {
                val cur = _state.value
                saveTurnSettings(
                    allowPublicTurnFallback = cur.allowPublicTurnFallback,
                    customTurnUrl = parsed.url,
                    customTurnUsername = parsed.username.ifBlank { cur.customTurnUsername },
                    customTurnCredential = parsed.credential.ifBlank { cur.customTurnCredential },
                )
                true
            }
            is DesktopNodeOnboardingHelper.ParsedNodeInput.SignedManifest -> {
                importBridgeManifestFromText(parsed.rawInput, null, "smart-wizard")
            }
            is DesktopNodeOnboardingHelper.ParsedNodeInput.PublisherKey -> {
                addTrustedManifestPublisher(parsed.keyHex)
                true
            }
            is DesktopNodeOnboardingHelper.ParsedNodeInput.Invalid -> {
                setActionMessage(parsed.reason, isError = true)
                false
            }
        }
    }

    fun importSmartNodeFromQrImage(path: String) {
        scope.launch {
            val decoded = decodeQrTextFromImage(path)
            if (decoded.isNullOrBlank()) {
                setActionMessage("Не удалось распознать QR-код на выбранном изображении.", isError = true)
            } else {
                smartAddNodeInput(decoded)
            }
        }
    }

    fun dismissPendingNodeBundle() {
        _state.update { it.copy(pendingNodeBundle = null) }
    }

    fun applyPendingNodeBundle(
        includeBridges: Boolean = true,
        includeDerp: Boolean = true,
        includeTurn: Boolean = true,
        includeManifest: Boolean = true,
    ) {
        val bundle = _state.value.pendingNodeBundle ?: return
        scope.launch {
            val activeCore = core ?: return@launch
            var addedBridges = 0
            var addedRelays = 0
            var appliedTurn = false
            var appliedManifest = false

            if (includeBridges) {
                bundle.bridges.forEach { line ->
                    val trimmed = line.trim()
                    if (trimmed.isNotEmpty() && trimmed.length <= 512 && activeCore.addBridgeDetailed(trimmed).success) {
                        addedBridges++
                    }
                }
            }
            if (includeDerp) {
                bundle.derpRelays.forEach { url ->
                    if (activeCore.addRelayNode(url.trim())) addedRelays++
                }
                if (bundle.useDefaultN0 == false && (addedRelays > 0 || _state.value.customRelays.isNotEmpty())) {
                    activeCore.setUseDefaultRelays(false)
                }
            }
            if (includeTurn && bundle.turn != null) {
                val cur = _state.value
                preferencesStore.saveTurnSettings(
                    allowPublicTurnFallback = cur.allowPublicTurnFallback,
                    customTurnUrl = bundle.turn.url.trim(),
                    customTurnUsername = bundle.turn.username.trim().ifBlank { cur.customTurnUsername },
                    customTurnCredential = bundle.turn.credential.trim().ifBlank { cur.customTurnCredential },
                )
                appliedTurn = true
            }
            if (includeManifest) {
                val keyHex = bundle.manifestKeyHex?.trim().orEmpty()
                if (keyHex.length == 64 && activeCore.addTrustedManifestPublisherDetailed(keyHex).success) {
                    appliedManifest = true
                }
                val mUrl = bundle.manifestUrl?.trim().orEmpty()
                if (mUrl.startsWith("https://")) {
                    preferencesStore.saveCustomBridgeBootstrap(mUrl, keyHex)
                    if (activeCore.importBridgeManifestUrlDetailed(mUrl, keyHex).success) {
                        appliedManifest = true
                    }
                }
            }
            _state.update { it.copy(pendingNodeBundle = null) }
            refreshFromCore()
            val summary = buildList {
                if (addedBridges > 0) add("мостов: $addedBridges")
                if (addedRelays > 0) add("DERP-реле: $addedRelays")
                if (appliedTurn) add("TURN")
                if (appliedManifest) add("манифест")
            }.joinToString(", ")
            setActionMessage(
                if (summary.isBlank()) "Связка обработана (новых изменений нет)."
                else "Применено из связки: $summary",
            )
        }
    }

    fun exportNodeBundleUri(label: String, includeTurnCredentials: Boolean): String {
        val s = _state.value
        val bridgeLines = s.bridgeStatus?.bridges.orEmpty().mapNotNull { b ->
            val proto = b.protocol.trim().lowercase()
            val addr = b.address.trim()
            if (proto.isNotEmpty() && addr.isNotEmpty()) "$proto $addr" else null
        }
        val turn = if (s.customTurnUrl.isNotBlank()) {
            com.ada.messenger.desktop.model.DesktopTurnBundleConfig(
                url = s.customTurnUrl.trim(),
                username = if (includeTurnCredentials) s.customTurnUsername.trim() else "",
                credential = if (includeTurnCredentials) s.customTurnCredential.trim() else "",
            )
        } else null
        val uri = DesktopNodeOnboardingHelper.encodeBundleUri(
            com.ada.messenger.desktop.model.DesktopNodeRelayBundle(
                version = 1,
                label = label.trim(),
                bridges = bridgeLines,
                derpRelays = s.customRelays,
                useDefaultN0 = s.useDefaultN0Relays,
                turn = turn,
                manifestUrl = s.customBootstrapUrl.trim().takeIf { it.isNotEmpty() },
                manifestKeyHex = s.customBootstrapPublicKey.trim().takeIf { it.isNotEmpty() },
            ),
        )
        _state.update { it.copy(exportedNodeBundleUri = uri) }
        return uri
    }

    fun updateDraft(value: String) {
        _state.update { it.copy(draft = value, sendError = null) }
    }

    fun sendDraft() {
        val snapshot = _state.value
        val conversationId = snapshot.activeConversationId ?: return
        val text = snapshot.draft.trim()
        if (text.isEmpty()) return

        val editing = snapshot.editingMessage
        if (editing != null) {
            _state.update { it.copy(draft = "", editingMessage = null, sendError = null) }
            scope.launch {
                val activeCore = core
                val ok = when {
                    activeCore == null -> false
                    conversationId.startsWith("d:") -> activeCore.editMessage(conversationId.removePrefix("d:"), editing.id, text)
                    conversationId.startsWith("g:") -> activeCore.editGroupMessage(conversationId.removePrefix("g:"), editing.id, text)
                    else -> false
                }
                if (ok) {
                    refreshFromCore(preferredConversationId = conversationId)
                } else {
                    setActionMessage("Не удалось отредактировать сообщение.", isError = true)
                }
            }
            return
        }

        val replyTo = snapshot.replyToMessage
        val optimistic = DesktopChatMessage(
            id = "optimistic-${System.nanoTime()}",
            sender = snapshot.peerId.orEmpty(),
            senderName = snapshot.displayName.orEmpty(),
            text = text,
            timestampMs = System.currentTimeMillis(),
            isMine = true,
            status = "sending",
            kind = "text",
            replyToId = replyTo?.id,
            replyToText = replyTo?.text,
        )

        _state.update {
            it.copy(
                draft = "",
                replyToMessage = null,
                sendError = null,
                messages = it.messages + optimistic,
            )
        }

        scope.launch {
            val activeCore = core
            val ok = when {
                activeCore == null -> false
                conversationId.startsWith("d:") && replyTo != null ->
                    activeCore.sendReply(conversationId.removePrefix("d:"), text, replyTo.id)
                conversationId.startsWith("d:") ->
                    activeCore.sendText(conversationId.removePrefix("d:"), text)
                conversationId.startsWith("g:") && replyTo != null ->
                    activeCore.sendGroupReply(conversationId.removePrefix("g:"), text, replyTo.id)
                conversationId.startsWith("g:") ->
                    activeCore.sendGroupText(conversationId.removePrefix("g:"), text)
                else -> false
            }

            if (ok) {
                refreshFromCore(preferredConversationId = conversationId)
            } else {
                _state.update { current ->
                    current.copy(
                        messages = current.messages.filterNot { it.id == optimistic.id },
                        sendError = "Не удалось отправить сообщение. Проверьте, что контакт уже добавлен и native library доступна desktop приложению.",
                    )
                }
            }
        }
    }

    fun clearPatternError() {
        _state.update { it.copy(patternError = null) }
    }

    fun clearSendError() {
        _state.update { it.copy(sendError = null) }
    }

    fun clearActionMessage() {
        _state.update { it.copy(actionMessage = null, actionMessageIsError = false) }
    }

    fun refreshWorkspace() {
        scope.launch {
            refreshFromCore()
        }
    }

    fun close() {
        pollJob?.cancel()
        pollJob = null
        clearUnlockedPatternCells()
        webRtcBridge?.dispose()
        webRtcBridge = null
        _videoCallState.value = DesktopVideoCallUiState()
        syncReceiveServer?.stop()
        syncReceiveServer = null
        radioEngine?.stop()
        radioEngine = null
        core?.close()
        core = null
        scope.cancel()
    }

    /** Lock the current session and return to the login screen. Identity files are preserved. */
    fun logout() {
        DesktopCallLog.info("desktop logout initiated")
        pollJob?.cancel()
        pollJob = null
        clearUnlockedPatternCells()
        webRtcBridge?.dispose()
        webRtcBridge = null
        _videoCallState.value = DesktopVideoCallUiState()
        syncReceiveServer?.stop()
        syncReceiveServer = null
        radioEngine?.stop()
        radioEngine = null
        core?.close()
        core = null
        val prefs = preferencesStore.load()
        val pinEnabled = identityStore.isPinEnabled()
        val recheckDue = pinEnabled && identityStore.isPatternRecheckDue(prefs.patternRecheckIntervalDays)
        _state.update { current ->
            DesktopSessionUiState(
                authMode = if (pinEnabled && !recheckDue) DesktopAuthMode.PinLogin else DesktopAuthMode.PatternLogin,
                initialized = false,
                isCleanMode = false,
                pinEnabled = pinEnabled,
                pinAlphanumeric = identityStore.isAlphanumericPin(),
                pinSessionOnly = identityStore.isSessionPinActive(),
                cleanPinEnabled = identityStore.isCleanPinEnabled(),
                killPinEnabled = identityStore.isKillPinEnabled(),
                pinAnchorBackend = identityStore.anchorBackend,
                pinLockoutRemainingSec = identityStore.pinLockoutRemainingSeconds(),
                pinWasCryptoShredded = identityStore.wasPinCryptoShredded(),
                allowScreenshots = prefs.allowScreenshots,
                lockOnMinimize = prefs.lockOnMinimize,
                syncServerPort = prefs.syncServerPort,
                patternRecheckIntervalDays = prefs.patternRecheckIntervalDays,
                wipeOnMaxPinFailures = prefs.wipeOnMaxPinFailures,
                storedDisplayName = identityStore.loadIdentityMeta()?.displayName,
                themeMode = current.themeMode,
                dataDirPath = current.dataDirPath,
                logFilePath = current.logFilePath,
                customBootstrapUrl = current.customBootstrapUrl,
                customBootstrapPublicKey = current.customBootstrapPublicKey,
            )
        }
    }

    /**
     * Stage 2.2: Full irreversible wipe of desktop profile (used by "New User" & Kill PIN):
     * Closes `DesktopAdaCore`, stops all servers/bridges, wipes `coreDataDir` (DBs/WAL/salt/cache),
     * `desktop-settings.json`, logs, PIN vault, protocol anchor, and deletes the TPM 2.0 key!
     */
    fun createNewUser() {
        DesktopCallLog.info("desktop full profile wipe initiated")
        pollJob?.cancel()
        pollJob = null
        clearUnlockedPatternCells()
        webRtcBridge?.dispose()
        webRtcBridge = null
        _videoCallState.value = DesktopVideoCallUiState()
        syncReceiveServer?.stop()
        syncReceiveServer = null
        wifiLinkServer?.stop()
        wifiLinkServer = null
        pendingSnapshotJson = null
        radioEngine?.stop()
        radioEngine = null
        core?.close()
        core = null
        blobDownloadMap.clear()
        completedTransferFileIds.clear()
        identityStore.secureWipeEverything(preferencesStore)
        DesktopCallLog.configure(identityStore.coreDataDir)
        val freshPrefs = preferencesStore.load()
        _state.update { current ->
            DesktopSessionUiState(
                authMode = DesktopAuthMode.Register,
                initialized = false,
                isCleanMode = false,
                pinEnabled = false,
                pinAnchorBackend = "none",
                allowScreenshots = freshPrefs.allowScreenshots,
                lockOnMinimize = freshPrefs.lockOnMinimize,
                syncServerPort = freshPrefs.syncServerPort,
                patternRecheckIntervalDays = freshPrefs.patternRecheckIntervalDays,
                wipeOnMaxPinFailures = freshPrefs.wipeOnMaxPinFailures,
                themeMode = current.themeMode,
                dataDirPath = current.dataDirPath,
                logFilePath = current.logFilePath,
            )
        }
    }

    private suspend fun bindCore(
        instance: DesktopAdaCore,
        displayName: String,
        peerId: String,
        unlockedCells: ByteArray,
    ) {
        pollJob?.cancel()
        webRtcBridge?.dispose()
        webRtcBridge = null
        _videoCallState.value = DesktopVideoCallUiState()
        core?.close()
        core = instance
        DesktopCallLog.info("desktop core bound; peer=${shortPeerId(peerId)}")
        replaceUnlockedPatternCells(unlockedCells)

        val aliases = contactAliases()
        val conversations = applyContactAliases(parseConversations(instance.getConversationsJson()), aliases)
        val activeConversationId = conversations.firstOrNull()?.id
        val messages = activeConversationId
            ?.let { conversationId ->
                applyMessageDisplayNames(
                    messages = parseMessages(instance.getMessagesJson(conversationId, 100)),
                    activeConversation = conversations.firstOrNull { it.id == conversationId },
                    aliases = aliases,
                )
            }
            ?: emptyList()
        val runtimeSnapshot = readRuntimeSnapshot(instance, conversations)

        identityStore.saveIdentityMeta(
            peerId = peerId,
            displayName = displayName,
            connectionProfile = runtimeSnapshot.bridgeStatus?.connectionProfile
                ?: identityStore.loadIdentityMeta()?.connectionProfile
                ?: DEFAULT_DESKTOP_CONNECTION_PROFILE,
        )

        val prefs = preferencesStore.load()
        val relayJson = runCatching { JSONObject(instance.listRelayNodesJson()) }.getOrNull()
        val customRelays = relayJson?.optJSONArray("custom")?.let { arr ->
            (0 until arr.length()).mapNotNull { i -> arr.optString(i).takeIf { it.isNotBlank() } }
        }.orEmpty()
        val useDefaultN0 = relayJson?.optBoolean("use_default_n0", true) ?: true
        val activePeerId = activeConversationId
            ?.takeIf { it.startsWith("d:") }
            ?.removePrefix("d:")
        val (activePeerSecurity, activePeerIsPq) = readActivePeerSecurity(instance, activePeerId)
        val (verifiedContacts, keyChangedPeers) = parseContactSecuritySummary(instance.listContactSecurityJson())

        val isRelayOnly = runtimeSnapshot.bridgeStatus?.relayOnly == true
        if (prefs.p2pRadioEnabled && !isRelayOnly) {
            ensureRadioEngineRunning(instance, relayOnly = false)
        } else {
            stopRadioEngine()
        }

        _state.value = _state.value.copy(
            authMode = if (identityStore.isPinEnabled()) DesktopAuthMode.PinLogin else DesktopAuthMode.PatternLogin,
            initialized = true,
            isCleanMode = false,
            patternLoading = false,
            patternError = null,
            pinEnabled = identityStore.isPinEnabled(),
            pinAlphanumeric = identityStore.isAlphanumericPin(),
            pinSessionOnly = identityStore.isSessionPinActive(),
            cleanPinEnabled = identityStore.isCleanPinEnabled(),
            killPinEnabled = identityStore.isKillPinEnabled(),
            pinAnchorBackend = identityStore.anchorBackend,
            pinLockoutRemainingSec = 0L,
            pinWasCryptoShredded = false,
            allowScreenshots = prefs.allowScreenshots,
            lockOnMinimize = prefs.lockOnMinimize,
            syncServerPort = prefs.syncServerPort,
            patternRecheckIntervalDays = prefs.patternRecheckIntervalDays,
            wipeOnMaxPinFailures = prefs.wipeOnMaxPinFailures,
            storedDisplayName = displayName,
            displayName = displayName,
            peerId = peerId,
            conversations = conversations,
            activeConversationId = activeConversationId,
            messages = messages,
            contactCardJson = runtimeSnapshot.contactCardJson,
            contactShareLink = runtimeSnapshot.contactShareLink,
            bridgeStatus = runtimeSnapshot.bridgeStatus,
            censorshipLevel = runtimeSnapshot.censorshipLevel,
            runtimeMetricsJson = runtimeSnapshot.metricsJson,
            callHistory = runtimeSnapshot.callHistory,
            callAvailability = runtimeSnapshot.callAvailability,
            activeCalls = runtimeSnapshot.activeCalls,
            incomingCall = null,
            draft = "",
            sendError = null,
            actionMessage = null,
            actionMessageIsError = false,
            p2pRadioEnabled = prefs.p2pRadioEnabled,
            p2pRadioActive = radioEngine?.isEngineRunning == true,
            p2pRadioPeersCount = radioEngine?.peerCount ?: 0,
            customRelays = customRelays,
            useDefaultN0Relays = useDefaultN0,
            allowPublicTurnFallback = prefs.allowPublicTurnFallback,
            customTurnUrl = prefs.customTurnUrl,
            customTurnUsername = prefs.customTurnUsername,
            customTurnCredential = prefs.customTurnCredential,
            activePeerDirectP2pPolicy = activePeerSecurity?.directP2pPolicy ?: "never",
            activePeerVerified = activePeerSecurity?.verified ?: false,
            activePeerSecurity = activePeerSecurity,
            activePeerIsPostQuantum = activePeerIsPq,
            verifiedContacts = verifiedContacts,
            keyChangedPeers = keyChangedPeers,
        )

        ensureSyncReceiveServerRunning(instance)
        startEventPolling()
    }

    private fun ensureRadioEngineRunning(c: DesktopAdaCore, relayOnly: Boolean) {
        if (relayOnly) {
            stopRadioEngine()
            return
        }
        if (radioEngine?.isEngineRunning == true) return
        try {
            val engine = DesktopP2pRadioEngine(core = c, scope = scope)
            engine.start()
            radioEngine = engine
            DesktopCallLog.info("DesktopP2pRadioEngine started (opt-in LAN Multicast 239.255.42.99:45824)")
        } catch (e: Exception) {
            DesktopCallLog.warn("DesktopP2pRadioEngine start failed: ${e.message}")
        }
    }

    private fun stopRadioEngine() {
        radioEngine?.stop()
        radioEngine = null
    }

    /**
     * If this device was previously paired with a phone (link key exists in KV)
     * and the sync server is not already running, bind a new [SyncReceiveServer]
     * and record its port.  Safe to call multiple times — it is a no-op when the
     * server is already up.
     */
    private fun ensureSyncReceiveServerRunning(c: DesktopAdaCore) {
        if (syncReceiveServer != null) return          // already running
        c.getLinkKeyHex() ?: return                   // not paired, nothing to do
        val syncServer = SyncReceiveServer(
            linkKeyProvider = { c.getLinkKeyHex() },
            onSyncPush = { linkKeyHex, dataB64 ->
                val ok = c.handleSyncPush(linkKeyHex, dataB64)
                if (!ok) DesktopCallLog.warn("SyncReceiveServer: handleSyncPush returned false")
            },
            onError = { msg -> DesktopCallLog.warn("SyncReceiveServer: $msg") },
            preferredPort = preferencesStore.load().syncServerPort,
        )
        try {
            syncServer.start()
            syncReceiveServer = syncServer
            DesktopCallLog.info("SyncReceiveServer auto-started on port ${syncServer.port}")
        } catch (e: Exception) {
            DesktopCallLog.warn("SyncReceiveServer auto-start failed: ${e.message}")
        }
    }

    private fun startEventPolling() {
        pollJob?.cancel()
        pollJob = scope.launch {
            while (isActive) {
                val activeCore = core ?: break
                val event = activeCore.pollEventJson(250)
                if (event != null) {
                    handleRuntimeEvent(event)
                    while (true) {
                        val queuedEvent = activeCore.pollEventJson(0) ?: break
                        handleRuntimeEvent(queuedEvent)
                    }
                    refreshFromCore()
                }
            }
        }
    }

    private suspend fun refreshFromCore(
        preferredConversationId: String? = _state.value.activeConversationId,
        ensuredConversation: DesktopConversationItem? = null,
    ) {
        val activeCore = core ?: return
        val aliases = contactAliases()
        val baseConversations = parseConversations(activeCore.getConversationsJson())
        val conversations = applyContactAliases(
            ensuredConversation
            ?.takeIf { candidate -> baseConversations.none { it.id == candidate.id } }
            ?.let { listOf(it) + baseConversations }
            ?: baseConversations,
            aliases,
        )
        val activeConversationId = preferredConversationId
            ?.takeIf { wanted -> conversations.any { it.id == wanted } }
            ?: conversations.firstOrNull()?.id
        val messages = activeConversationId
            ?.let { conversationId ->
                applyMessageDisplayNames(
                    messages = parseMessages(activeCore.getMessagesJson(conversationId, 100)),
                    activeConversation = conversations.firstOrNull { it.id == conversationId },
                    aliases = aliases,
                )
            }
            ?: emptyList()
        val runtimeSnapshot = readRuntimeSnapshot(activeCore, conversations)
        val prefs = preferencesStore.load()
        val relayJson = runCatching { JSONObject(activeCore.listRelayNodesJson()) }.getOrNull()
        val customRelays = relayJson?.optJSONArray("custom")?.let { arr ->
            (0 until arr.length()).mapNotNull { i -> arr.optString(i).takeIf { it.isNotBlank() } }
        }.orEmpty()
        val useDefaultN0 = relayJson?.optBoolean("use_default_n0", true) ?: true
        val activePeerId = activeConversationId
            ?.takeIf { it.startsWith("d:") }
            ?.removePrefix("d:")
        val activeGroupIdHex = activeConversationId
            ?.takeIf { it.startsWith("g:") }
            ?.removePrefix("g:")
        val activeGroupInfo = activeGroupIdHex?.let { gid ->
            activeCore.getGroupInfoJson(gid)?.let { parseGroupInfo(it, aliases) }
        }
        val (activePeerSecurity, activePeerIsPq) = readActivePeerSecurity(activeCore, activePeerId)
        val (verifiedContacts, keyChangedPeers) = parseContactSecuritySummary(activeCore.listContactSecurityJson())
        val publishersJson = runCatching { JSONObject(activeCore.listTrustedManifestPublishersJson()) }.getOrNull()
        val trustedPublishers = publishersJson?.optJSONArray("publishers")?.let { arr ->
            (0 until arr.length()).mapNotNull { i ->
                val item = arr.optJSONObject(i) ?: return@mapNotNull null
                val keyHex = item.optString("public_key_hex", "")
                if (keyHex.isBlank()) return@mapNotNull null
                val builtin = item.optBoolean("builtin", false)
                val bridgeCount = item.optInt("bridge_count", 0)
                DesktopTrustedManifestPublisher(
                    keyHex = keyHex,
                    fingerprint = item.optString("fingerprint", keyHex.take(16)),
                    source = if (builtin) "Встроенный • мостов: $bridgeCount" else "Пользовательский • мостов: $bridgeCount",
                    canRevoke = true,
                )
            }
        }.orEmpty()

        val isRelayOnlyNow = runtimeSnapshot.bridgeStatus?.relayOnly == true
        if (isRelayOnlyNow && radioEngine?.isEngineRunning == true) {
            stopRadioEngine()
        }

        _state.update { current ->
            current.copy(
                pinEnabled = identityStore.isPinEnabled(),
                conversations = conversations,
                activeConversationId = activeConversationId,
                messages = messages,
                contactCardJson = runtimeSnapshot.contactCardJson,
                contactShareLink = runtimeSnapshot.contactShareLink,
                bridgeStatus = runtimeSnapshot.bridgeStatus,
                censorshipLevel = runtimeSnapshot.censorshipLevel,
                runtimeMetricsJson = runtimeSnapshot.metricsJson,
                callHistory = runtimeSnapshot.callHistory,
                callAvailability = runtimeSnapshot.callAvailability ?: current.callAvailability,
                activeCalls = runtimeSnapshot.activeCalls,
                incomingCall = refreshIncomingCallDisplayName(current.incomingCall, conversations, aliases),
                displayName = activeCore.getDisplayName() ?: current.displayName,
                peerId = activeCore.getPeerId() ?: current.peerId,
                p2pRadioEnabled = prefs.p2pRadioEnabled,
                p2pRadioActive = radioEngine?.isEngineRunning == true,
                p2pRadioPeersCount = radioEngine?.peerCount ?: 0,
                customRelays = customRelays,
                useDefaultN0Relays = useDefaultN0,
                allowPublicTurnFallback = prefs.allowPublicTurnFallback,
                customTurnUrl = prefs.customTurnUrl,
                customTurnUsername = prefs.customTurnUsername,
                customTurnCredential = prefs.customTurnCredential,
                activePeerDirectP2pPolicy = activePeerSecurity?.directP2pPolicy ?: "never",
                activePeerVerified = activePeerSecurity?.verified ?: false,
                activePeerSecurity = activePeerSecurity,
                activePeerIsPostQuantum = activePeerIsPq,
                activeGroupInfo = activeGroupInfo,
                minimizeToTrayOnClose = prefs.minimizeToTrayOnClose,
                hideNotificationPreview = prefs.hideNotificationPreview,
                verifiedContacts = verifiedContacts,
                keyChangedPeers = keyChangedPeers,
                trustedManifestPublishers = trustedPublishers,
            )
        }
    }

    private fun setPatternError(message: String) {
        _state.update {
            it.copy(
                patternLoading = false,
                patternError = message,
            )
        }
    }

    private fun loginWithStoredCells(
        stored: StoredIdentityMeta,
        cells: ByteArray,
        authMode: DesktopAuthMode,
        invalidCredentialMessage: String,
    ) {
        scope.launch {
            _state.update {
                it.copy(
                    authMode = authMode,
                    storedDisplayName = stored.displayName,
                    patternLoading = true,
                    patternError = null,
                    sendError = null,
                )
            }

            try {
                val effectiveProfile = preferredDesktopConnectionProfile(stored.connectionProfile)
                DesktopAdaCore.initTracing(identityStore.coreDataDir.toString())
                val instance = DesktopAdaCore.createFromPattern(
                    cells = cells,
                    displayName = stored.displayName,
                    dataDir = identityStore.coreDataDir.toString(),
                    connectionProfile = effectiveProfile,
                ) ?: run {
                    setPatternError("Не удалось открыть локальный профиль.")
                    return@launch
                }

                val derivedPeerId = instance.getPeerId().orEmpty()
                if (derivedPeerId != stored.peerId) {
                    instance.close()
                    setPatternError(invalidCredentialMessage)
                    return@launch
                }

                if (effectiveProfile != stored.connectionProfile) {
                    identityStore.updateConnectionProfile(effectiveProfile)
                    DesktopCallLog.info(
                        "desktop connection profile migrated on stored login: ${stored.connectionProfile} -> $effectiveProfile",
                    )
                }

                identityStore.recordPatternVerified()
                bindCore(instance, stored.displayName, derivedPeerId, cells)
            } catch (error: Throwable) {
                DesktopCallLog.warn("desktop stored-cells login failed", error)
                setPatternError(error.message ?: "Не удалось открыть native ada_core runtime.")
            }
        }
    }

    private fun setActionMessage(message: String, isError: Boolean = false) {
        _state.update {
            it.copy(
                actionMessage = message,
                actionMessageIsError = isError,
            )
        }
    }

    private fun normalizePin(pin: String): String? {
        val normalized = pin.trim()
        return normalized.takeIf { it.length in 4..64 }
    }

    private fun preferredDesktopConnectionProfile(profile: String?): String {
        val normalized = normalizeConnectionProfile(profile)
        return if (normalized == "auto") {
            DEFAULT_DESKTOP_CONNECTION_PROFILE
        } else {
            normalized
        }
    }

    private fun copyUnlockedPatternCells(): ByteArray? = synchronized(this) {
        unlockedPatternCells?.copyOf()
    }

    private fun replaceUnlockedPatternCells(cells: ByteArray) {
        synchronized(this) {
            unlockedPatternCells?.fill(0)
            unlockedPatternCells = cells.copyOf()
        }
    }

    private fun clearUnlockedPatternCells() {
        synchronized(this) {
            unlockedPatternCells?.fill(0)
            unlockedPatternCells = null
        }
    }

    private fun readActivePeerSecurity(
        activeCore: DesktopAdaCore,
        peerId: String?,
    ): Pair<DesktopContactSecurityInfo?, Boolean> {
        if (peerId.isNullOrBlank()) return null to false
        val sec = parseContactSecurity(activeCore.getContactSecurityJson(peerId))
        val isPq = runCatching { activeCore.isPeerPostQuantum(peerId) }
            .getOrDefault(sec?.isPostQuantum ?: false)
        return sec?.copy(isPostQuantum = isPq) to isPq
    }

    private fun readRuntimeSnapshot(
        activeCore: DesktopAdaCore,
        conversations: List<DesktopConversationItem>,
    ): RuntimeSnapshot {
        val contactCardJson = activeCore.getContactCardJson()
        return RuntimeSnapshot(
            contactCardJson = contactCardJson,
            contactShareLink = contactCardJson?.let { json ->
                runCatching { DesktopAdaCore.encodeContactShortLink(json) }.getOrNull()
            },
            bridgeStatus = parseBridgeStatus(activeCore.getBridgeStatusJson()),
            censorshipLevel = parseCensorshipLevel(activeCore.detectCensorshipJson()),
            metricsJson = activeCore.getMetricsSnapshot(),
            callAvailability = parseCallAvailability(activeCore.getCallAvailabilityJson()),
            activeCalls = parseActiveCalls(activeCore.getActiveCallsJson(), conversations),
            callHistory = parseCallHistory(activeCore.getCallHistoryJson(200), conversations),
        )
    }

    private fun contactAliases(): Map<String, String> =
        preferencesStore.contactAliases().filterValues { it.isNotBlank() }

    private fun applyContactAliases(
        conversations: List<DesktopConversationItem>,
        aliases: Map<String, String>,
    ): List<DesktopConversationItem> = conversations.map { conversation ->
        if (!conversation.isDirect) {
            conversation
        } else {
            aliases[conversation.id.removePrefix("d:")]
                ?.takeIf { it.isNotBlank() }
                ?.let { alias -> conversation.copy(displayName = alias) }
                ?: conversation
        }
    }

    private fun applyMessageDisplayNames(
        messages: List<DesktopChatMessage>,
        activeConversation: DesktopConversationItem?,
        aliases: Map<String, String>,
    ): List<DesktopChatMessage> {
        val directPeerId = activeConversation
            ?.takeIf { it.isDirect }
            ?.id
            ?.removePrefix("d:")
        val directDisplayName = activeConversation
            ?.takeIf { it.isDirect }
            ?.displayName

        return messages.map { message ->
            if (message.isMine) {
                message
            } else {
                val resolvedName = aliases[message.sender]
                    ?.takeIf { it.isNotBlank() }
                    ?: if (directPeerId == message.sender) {
                        directDisplayName
                    } else {
                        null
                    }
                    ?: message.senderName.takeIf { it.isNotBlank() }
                    ?: shortPeerId(message.sender)
                message.copy(senderName = resolvedName)
            }
        }
    }

    private fun activeDirectPeerId(): String? =
        _state.value.activeConversationId
            ?.takeIf { it.startsWith("d:") }
            ?.removePrefix("d:")

    private fun activeGroupId(): String? =
        _state.value.activeConversationId
            ?.takeIf { it.startsWith("g:") }
            ?.removePrefix("g:")

    private fun mediaBridge(): DesktopWebRtcBridge =
        webRtcBridge ?: DesktopWebRtcBridge(
            coreProvider = { core },
            turnPrefsProvider = { preferencesStore.load() },
            onError = { message -> setActionMessage(message, isError = true) },
            onVideoStateChanged = { videoState -> _videoCallState.value = videoState },
        ).also { bridge ->
            webRtcBridge = bridge
        }

    private fun startDesktopCall(kindLabel: String, hasVideo: Boolean) {
        val peerId = activeDirectPeerId()
        if (peerId == null) {
            setActionMessage("Звонки доступны только в direct chat.", isError = true)
            return
        }

        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val availability = parseCallAvailability(activeCore.getCallAvailabilityJson())
            if (availability != null) {
                _state.update { it.copy(callAvailability = availability) }
            }

            when {
                availability == null -> {
                    DesktopCallLog.warn("desktop call start preflight missing for peer=${shortPeerId(peerId)}")
                    setActionMessage("Не удалось прочитать call preflight из runtime.", isError = true)
                }

                !availability.available -> {
                    DesktopCallLog.warn(
                        "desktop call preflight rejected peer=${shortPeerId(peerId)} detail=${availability.detail}",
                    )
                    setActionMessage(availability.detail, isError = true)
                }

                else -> {
                    val callStart = mediaBridge().startOutgoingCall(peerId, hasVideo)
                    if (callStart.success) {
                        refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                        DesktopCallLog.info(
                            "desktop call started peer=${shortPeerId(peerId)} video=$hasVideo callId=${callStart.callId}",
                        )
                        setActionMessage("$kindLabel с ${shortPeerId(peerId)} запущен. Desktop media engine активен.")
                    } else {
                        refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                        DesktopCallLog.warn(
                            "desktop call start failed peer=${shortPeerId(peerId)} video=$hasVideo reason=${callStart.error}",
                        )
                        setActionMessage(callStart.error ?: "$kindLabel не удалось запустить.", isError = true)
                    }
                }
            }
        }
    }

    private suspend fun handleRuntimeEvent(eventJson: String) {
        val raw = runCatching { JSONObject(eventJson) }.getOrNull() ?: return
        when (raw.optString("type")) {
            "ContactKeyChanged" -> {
                val peerId = raw.optString("peer_id", "")
                val ikAuthenticated = raw.optBoolean("ik_authenticated", false)
                if (peerId.isNotBlank()) {
                    _state.update { current ->
                        current.copy(keyChangedPeers = current.keyChangedPeers + peerId)
                    }
                    val peerName = resolveCallDisplayName(
                        peerId = peerId,
                        groupId = null,
                        conversations = _state.value.conversations,
                        aliases = contactAliases(),
                    )
                    setActionMessage(
                        if (ikAuthenticated) {
                            "Ключ безопасности контакта $peerName изменился. Сверьте код безопасности перед продолжением."
                        } else {
                            "⚠️ Ключ контакта $peerName изменился БЕЗ подписи владельца (возможна MITM-атака)!"
                        },
                        isError = true,
                    )
                }
                refreshFromCore(preferredConversationId = _state.value.activeConversationId)
            }

            "SendViaLocalMesh" -> {
                val peerB64 = raw.optString("peer", "")
                val payloadB64 = raw.optString("payload", "")
                val engine = radioEngine
                if (peerB64.isNotBlank() &&
                    payloadB64.isNotBlank() &&
                    engine != null &&
                    engine.isEngineRunning &&
                    _state.value.bridgeStatus?.relayOnly != true
                ) {
                    runCatching {
                        val wireBytes = Base64.getDecoder().decode(payloadB64)
                        engine.sendBytes(peerB64, wireBytes)
                    }.onFailure { err ->
                        DesktopCallLog.warn("SendViaLocalMesh dispatch failed: ${err.message}")
                    }
                }
            }

            "BlobAvailable" -> {
                val fileId = raw.optString("file_id", "")
                val from = raw.optString("from", "")
                val hash = raw.optString("hash", "")
                if (fileId.isNotBlank() && from.isNotBlank() && hash.isNotBlank()) {
                    blobDownloadMap[fileId] = BlobDownloadInfo(fromPeerB64 = from, hashHex = hash)
                    _state.update { current ->
                        current.copy(downloadableFileIds = current.downloadableFileIds + fileId)
                    }
                }
            }

            "TransferEvent" -> {
                val event = raw.optString("event", "")
                if (event == "completed") {
                    val transferId = raw.optString("transfer_id", "")
                    if (transferId.isNotBlank()) {
                        completedTransferFileIds.add(transferId)
                        _state.update { current ->
                            current.copy(downloadableFileIds = current.downloadableFileIds + transferId)
                        }
                    }
                }
                if (event == "completed" || event == "failed" || event == "cancelled") {
                    refreshFromCore(preferredConversationId = _state.value.activeConversationId)
                }
            }

            "MessageReceived" -> {
                val sender = raw.optString("sender", "")
                val groupId = raw.optString("group_id", "").trim()
                val convId = if (groupId.isNotEmpty()) "g:$groupId" else "d:$sender"
                if (convId == _state.value.activeConversationId) {
                    _state.update { it.copy(activePeerTyping = false) }
                }
                val hidePreview = _state.value.hideNotificationPreview
                val senderLabel = contactAliases()[sender]
                    ?: raw.optString("sender_name", "").ifBlank { shortPeerId(sender) }
                val title = if (hidePreview) "ADA — Новое сообщение" else "ADA — $senderLabel"
                val body = if (hidePreview) {
                    "Получено новое зашифрованное сообщение"
                } else {
                    raw.optString("text", "Новое сообщение").take(90)
                }
                onDesktopNotification?.invoke(title, body)
            }

            "PeerTyping", "Typing" -> {
                val peer = raw.optString("peer", raw.optString("sender", ""))
                if (peer.isNotBlank() && _state.value.activeConversationId == "d:$peer") {
                    _state.update { it.copy(activePeerTyping = true) }
                    typingClearJob?.cancel()
                    typingClearJob = scope.launch {
                        delay(4_000L)
                        _state.update { it.copy(activePeerTyping = false) }
                    }
                }
            }

            "IncomingCall" -> {
                val incoming = parseIncomingCallEvent(
                    json = eventJson,
                    conversations = _state.value.conversations,
                    aliases = contactAliases(),
                ) ?: return

                if (hasConflictingCallForIncoming(incoming)) {
                    core?.declineCall(incoming.callId, incoming.peerId)
                    setActionMessage(
                        "Входящий звонок от ${incoming.displayName} отклонён: на desktop уже есть активный звонок.",
                        isError = true,
                    )
                    return
                }

                _state.update { it.copy(incomingCall = incoming) }
                val hidePreview = _state.value.hideNotificationPreview
                onDesktopNotification?.invoke(
                    if (hidePreview) "ADA — Входящий звонок" else "ADA — Звонок от ${incoming.displayName}",
                    if (incoming.hasVideo) "Входящий видеозвонок" else "Входящий аудиозвонок",
                )
                setActionMessage(
                    if (incoming.groupId != null || incoming.callSessionId != null) {
                        "Входящий групповой звонок (${incoming.displayName}). Можно принять или отклонить."
                    } else if (incoming.hasVideo) {
                        "Входящий видеозвонок от ${incoming.displayName}. Можно принять или отклонить."
                    } else {
                        "Входящий звонок от ${incoming.displayName}. Можно принять или отклонить."
                    },
                )
            }

            "IceCandidate" -> {
                webRtcBridge?.onRemoteIceCandidate(
                    callIdHex = raw.optString("call_id", ""),
                    peerIdB64 = raw.optString("peer", ""),
                    candidate = raw.optString("candidate", ""),
                    sdpMid = raw.optString("sdp_mid", "").ifBlank { null },
                    sdpMLineIndex = raw.optInt("sdp_mline_index", 0),
                )
            }

            "IceRestartOffer" -> {
                webRtcBridge?.acceptIceRestartOffer(
                    callIdHex = raw.optString("call_id", ""),
                    peerIdB64 = raw.optString("peer", ""),
                    offerSdp = raw.optString("offer_sdp", ""),
                )
            }

            "IceRestartAnswer" -> {
                webRtcBridge?.onIceRestartAnswer(
                    callIdHex = raw.optString("call_id", ""),
                    answerSdp = raw.optString("answer_sdp", ""),
                )
            }

            "CallFailed" -> {
                val callId = raw.optString("call_id", "")
                val peer = raw.optString("peer", "")
                val reason = raw.optString("reason", "failed")
                webRtcBridge?.onCallEnded(
                    callIdHex = callId.ifBlank { null },
                    peerIdB64 = peer.ifBlank { null },
                )
                _state.update { cur ->
                    cur.copy(incomingCall = cur.incomingCall?.takeUnless { it.callId == callId })
                }
                val msg = when (reason.lowercase()) {
                    "timeout" -> "Абонент не ответил (таймаут вызова)."
                    "missed" -> "Пропущенный вызов."
                    "busy" -> "Абонент занят в другом звонке."
                    "rejected" -> "Вызов отклонён собеседником."
                    "invite_delivery_failed" -> "Не удалось доставить сигнал вызова — проверьте сеть или мост."
                    else -> "Звонок завершился с ошибкой ($reason)."
                }
                setActionMessage(msg, isError = true)
            }

            "CallUnavailable" -> {
                val peer = raw.optString("peer", "")
                val detail = raw.optString("detail", "").trim()
                webRtcBridge?.onCallEnded(peerIdB64 = peer.ifBlank { null })
                setActionMessage(
                    detail.ifBlank { "Звонок недоступен: сейчас нет realtime-маршрута (offline или только mailbox-мост)." },
                    isError = true,
                )
            }

            "CallStateChanged" -> {
                val callId = raw.optString("call_id", "")
                val stateName = raw.optString("state", "")
                if (stateName == "Active") {
                    val answerSdp = raw.optString("answer_sdp", "")
                    if (callId.isNotBlank() && answerSdp.isNotBlank()) {
                        webRtcBridge?.onRemoteAnswerReceived(callId, answerSdp)
                    }
                    clearIncomingCall(callId)
                }
                if (stateName == "Ended" || stateName == "Failed") {
                    webRtcBridge?.onCallEnded(
                        callIdHex = callId.ifBlank { null },
                        peerIdB64 = raw.optString("peer", "").ifBlank { null },
                    )
                    val displayName = resolveCallDisplayName(
                        peerId = raw.optString("peer", ""),
                        groupId = raw.optString("group_id", "").ifBlank { null },
                        conversations = _state.value.conversations,
                        aliases = contactAliases(),
                    )
                    _state.update { current ->
                        current.copy(
                            incomingCall = current.incomingCall?.takeUnless { incoming -> incoming.callId == callId },
                        )
                    }
                    val subject = displayName.takeIf { it.isNotBlank() }?.let { "с $it" } ?: ""
                    setActionMessage(
                        if (stateName == "Failed") {
                            "Звонок $subject завершился с ошибкой.".replace("  ", " ").trim()
                        } else {
                            "Звонок $subject завершён.".replace("  ", " ").trim()
                        },
                        isError = stateName == "Failed",
                    )
                }
            }
        }
    }

    private fun hasConflictingCallForIncoming(incoming: DesktopIncomingCall): Boolean {
        val current = _state.value
        if (current.incomingCall?.callId?.takeIf { it != incoming.callId } != null) {
            return true
        }
        return current.activeCalls.any { active ->
            active.callId.isBlank() || active.callId != incoming.callId
        }
    }

    private fun clearIncomingCall(callId: String) {
        if (callId.isBlank()) return
        _state.update { current ->
            current.copy(
                incomingCall = current.incomingCall?.takeUnless { incoming -> incoming.callId == callId },
            )
        }
    }

    private fun refreshIncomingCallDisplayName(
        incomingCall: DesktopIncomingCall?,
        conversations: List<DesktopConversationItem>,
        aliases: Map<String, String>,
    ): DesktopIncomingCall? {
        if (incomingCall == null) return null
        val displayName = resolveCallDisplayName(
            peerId = incomingCall.peerId,
            groupId = incomingCall.groupId,
            conversations = conversations,
            aliases = aliases,
        )
        return if (displayName == incomingCall.displayName) {
            incomingCall
        } else {
            incomingCall.copy(displayName = displayName)
        }
    }

    private fun resolveCallDisplayName(
        peerId: String,
        groupId: String?,
        conversations: List<DesktopConversationItem>,
        aliases: Map<String, String>,
    ): String = when {
        !groupId.isNullOrBlank() -> conversations.firstOrNull { it.id == "g:$groupId" }?.displayName
            ?: "Групповой звонок"
        peerId.isBlank() -> "Неизвестный контакт"
        aliases[peerId].isNullOrBlank().not() -> aliases[peerId].orEmpty()
        else -> conversations.firstOrNull { it.id == "d:$peerId" }?.displayName
            ?: shortPeerId(peerId)
    }

    private fun detectMimeType(path: java.nio.file.Path): String {
        val detected = runCatching { Files.probeContentType(path) }
            .getOrNull()
            ?.trim()
            .orEmpty()
        if (detected.isNotBlank()) {
            return detected
        }

        return when (path.fileName?.toString().orEmpty().substringAfterLast('.', "").lowercase()) {
            "png" -> "image/png"
            "jpg", "jpeg" -> "image/jpeg"
            "webp" -> "image/webp"
            "gif" -> "image/gif"
            "pdf" -> "application/pdf"
            "txt" -> "text/plain"
            "json" -> "application/json"
            "mp4" -> "video/mp4"
            "mp3" -> "audio/mpeg"
            else -> "application/octet-stream"
        }
    }

    private fun parseContactImportInput(input: String): String? {
        val normalized = input.trim()
            .removePrefix("<")
            .removeSuffix(">")
            .trim()

        return when {
            normalized.startsWith("ada://s/") -> DesktopAdaCore.decodeContactShortLink(normalized)
            normalized.startsWith("ada://add-contact") -> decodeLegacyContactLink(normalized)
            normalized.startsWith("{") -> runCatching {
                JSONObject(normalized).getString("id")
                normalized
            }.getOrNull()
            else -> null
        }
    }

    private fun parseBridgeManifestImportInput(
        input: String,
        trustedPublicKeyHex: String? = null,
        sourceHint: String = "manual",
    ): PendingBridgeManifestImport? {
        val normalized = input.trim()
            .removePrefix("<")
            .removeSuffix(">")
            .trim()
        val fallbackKey = normalizeManifestPublicKeyHex(trustedPublicKeyHex)

        if (normalized.startsWith("ada://bridge-manifest")) {
            val uri = runCatching { URI(normalized) }.getOrNull() ?: return null
            if (uri.scheme != "ada" || uri.host != "bridge-manifest") {
                return null
            }

            val params = parseQueryParams(uri.rawQuery.orEmpty())
            val linkKey = normalizeManifestPublicKeyHex(params["key"]) ?: fallbackKey
            val encodedData = params["data"]?.takeIf { it.isNotBlank() }
                ?: params["manifest"]?.takeIf { it.isNotBlank() }
            val manifestUrl = params["url"]?.trim().orEmpty()

            // Step 1.2: Strictly HTTPS only (forbids http:// SSRF and cleartext manifest fetch).
            if (manifestUrl.startsWith("https://")) {
                return PendingBridgeManifestImport(
                    manifestUrl = manifestUrl,
                    trustedPublicKeyHex = linkKey,
                    source = manifestUrl,
                    noticeLabel = sourceLabelForManifestUrl(manifestUrl),
                )
            }

            if (!encodedData.isNullOrBlank()) {
                val manifestJson = runCatching {
                    String(Base64.getUrlDecoder().decode(encodedData), Charsets.UTF_8)
                }.getOrNull() ?: return null

                return PendingBridgeManifestImport(
                    manifestJson = manifestJson,
                    trustedPublicKeyHex = linkKey,
                    source = "deeplink",
                    noticeLabel = "QR/deeplink",
                )
            }

            return null
        }

        if (normalized.startsWith("https://")) {
            return PendingBridgeManifestImport(
                manifestUrl = normalized,
                trustedPublicKeyHex = fallbackKey,
                source = normalized,
                noticeLabel = sourceLabelForManifestUrl(normalized),
            )
        }

        if (!normalized.startsWith("{")) {
            return null
        }

        val manifestJson = runCatching {
            val obj = JSONObject(normalized)
            if (!obj.has("payload_json") || !obj.has("signature_hex")) {
                null
            } else {
                normalized
            }
        }.getOrNull() ?: return null

        return PendingBridgeManifestImport(
            manifestJson = manifestJson,
            trustedPublicKeyHex = fallbackKey,
            source = sourceHint,
            noticeLabel = sourceHint,
        )
    }

    private fun importBridgeManifestPayload(payload: PendingBridgeManifestImport) {
        scope.launch {
            val activeCore = core
            if (activeCore == null) {
                setActionMessage("Desktop runtime ещё не инициализирован.", isError = true)
                return@launch
            }

            val trustedKey = payload.trustedPublicKeyHex.orEmpty()
            val result = when {
                payload.manifestJson != null -> activeCore.importBridgeManifestJsonDetailed(
                    payload.manifestJson,
                    payload.source,
                    trustedKey,
                )

                payload.manifestUrl != null -> activeCore.importBridgeManifestUrlDetailed(
                    payload.manifestUrl,
                    trustedKey,
                )

                else -> DesktopBridgeOperationResult(false, "missing bridge manifest payload")
            }

            if (result.success) {
                if (payload.persistBootstrap) {
                    preferencesStore.saveCustomBridgeBootstrap(payload.manifestUrl.orEmpty(), trustedKey)
                    _state.update {
                        it.copy(
                            customBootstrapUrl = payload.manifestUrl.orEmpty(),
                            customBootstrapPublicKey = trustedKey,
                        )
                    }
                }
                refreshFromCore()
                setActionMessage("Bridge manifest импортирован: ${payload.noticeLabel}")
            } else {
                setActionMessage(formatBridgeFailure(result.error), isError = true)
            }
        }
    }

    private fun decodeLegacyContactLink(input: String): String? {
        val encoded = parseQueryParams(input.substringAfter('?', ""))["card"].orEmpty()
        if (encoded.isBlank()) return null
        return runCatching {
            String(Base64.getUrlDecoder().decode(encoded), Charsets.UTF_8)
        }.getOrNull()
    }

    private fun parseQueryParams(rawQuery: String): Map<String, String> =
        rawQuery
            .split('&')
            .mapNotNull { part ->
                if (part.isBlank()) {
                    null
                } else {
                    val pieces = part.split('=', limit = 2)
                    val key = URLDecoder.decode(pieces[0], Charsets.UTF_8.name())
                    val value = URLDecoder.decode(pieces.getOrElse(1) { "" }, Charsets.UTF_8.name())
                    key to value
                }
            }
            .toMap()

    private fun normalizeManifestPublicKeyHex(value: String?): String? {
        val normalized = value?.trim()?.replace(":", "")?.uppercase().orEmpty()
        return normalized.ifBlank { null }
    }

    private fun sourceLabelForManifestUrl(url: String): String =
        runCatching { URI(url).host }.getOrNull().orEmpty().ifBlank { url }

    private fun formatBridgeFailure(error: String?): String {
        val reason = error
            ?.trim()
            ?.removePrefix("Bridge error: ")
            ?.takeIf { it.isNotBlank() }
            ?.take(240)
        return if (reason == null) {
            "Не удалось импортировать bridge manifest."
        } else {
            "Не удалось импортировать bridge manifest: $reason"
        }
    }

    private fun parseContactIdentity(contactJson: String): ParsedContactIdentity? = runCatching {
        val obj = JSONObject(contactJson)
        val peerId = obj.getString("id")
        val displayName = obj.optString("name", obj.optString("display_name", "")).trim().ifBlank { null }
        ParsedContactIdentity(peerId, displayName)
    }.getOrNull()

    private fun formatConnectionProfile(profile: String): String = when (profile) {
        "normal" -> "Normal"
        "mobile_saver" -> "Mobile Saver"
        "censored_light" -> "Censored Light"
        "censored_heavy" -> "Censored Heavy"
        "allowlist_only" -> "Allowlist Only"
        "incident_safe" -> "Incident Safe"
        else -> "Auto"
    }

    private fun parseCensorshipLevel(json: String): String = runCatching {
        JSONObject(json).optString("level", "None")
    }.getOrDefault("None")

    private fun shortPeerId(peerId: String): String =
        if (peerId.length <= 12) peerId else peerId.take(8) + "…" + peerId.takeLast(4)

    private data class ParsedContactIdentity(
        val id: String,
        val displayName: String?,
    )
}