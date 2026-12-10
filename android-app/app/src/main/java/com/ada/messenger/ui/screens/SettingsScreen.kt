package com.ada.messenger.ui.screens

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatDelegate
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.ui.draw.clip
import com.ada.messenger.ui.theme.adaColors
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.clickable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.ui.graphics.Color
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.sp
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.core.os.LocaleListCompat
import com.ada.messenger.BuildConfig
import com.ada.messenger.R
import com.ada.messenger.core.AdaConfig
import com.ada.messenger.core.AdaCoreViewModel
import com.ada.messenger.core.LocalMeshManager
import com.ada.messenger.service.MeshRadioForegroundService
import com.ada.messenger.core.PinCheckResult
import com.ada.messenger.ui.components.AvatarPickerDialog
import com.ada.messenger.ui.components.OwnAvatar
import com.ada.messenger.ui.theme.ThemeMode
import androidx.compose.runtime.collectAsState
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * Settings screen.
 * Currently exposes:
 * - PIN code management (set / change / disable)
 *
 * Passed [patternCells] are the cells that were used to login in this session
 * (held in memory, never persisted as plaintext). They're needed to encrypt a new
 * PIN store without asking the user to re-enter the pattern.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(
    viewModel: AdaCoreViewModel,
    patternCells: ByteArray?,
    onBack: () -> Unit,
    onLinkDesktop: () -> Unit = {},
    onOpenNodesAndRelays: () -> Unit = {},
    currentThemeMode: ThemeMode = ThemeMode.SYSTEM,
    currentDynamicColor: Boolean = true,
    onThemeModeChange: (ThemeMode) -> Unit = {},
    onDynamicColorChange: (Boolean) -> Unit = {},
    currentLocaleTag: String = "",
    onLocaleChange: (String) -> Unit = {},
    onScreenshotPolicyChange: () -> Unit = {},
) {
    val context = LocalContext.current
    val clipboardManager = LocalClipboardManager.current
    val scope   = rememberCoroutineScope()
    val appLock = viewModel.appLock

    // Local states that mirror appLock (re-read after changes)
    var pinEnabled       by remember { mutableStateOf(appLock.isPinEnabled) }
    var cleanPinEnabled  by remember { mutableStateOf(appLock.isCleanPinEnabled) }
    var killPinEnabled   by remember { mutableStateOf(appLock.isKillPinEnabled) }
    var notifContent     by remember { mutableStateOf(appLock.notificationShowContent) }
    var allowScreenshots by remember { mutableStateOf(appLock.allowScreenshots) }
    
    // Data & Retention settings
    var autoWipeDays by remember { mutableStateOf(appLock.autoWipeDays) }
    var cacheSizeMb by remember { mutableStateOf(appLock.cacheSizeMb) }
    var attachmentAgeDays by remember { mutableStateOf(appLock.attachmentAgeDays) }
    var zeroSecretAtRest by remember { mutableStateOf(viewModel.isZeroSecretAtRest()) }
    var bgKeyExpiryHours by remember { mutableStateOf(viewModel.getBackgroundKeyExpiryHours()) }
    var patternRecheckDays by remember { mutableStateOf(appLock.patternRecheckIntervalDays) }
    var wipeOnMaxPinFailures by remember { mutableStateOf(appLock.wipeOnMaxPinFailures) }
    var requireDeviceAuthPin by remember { mutableStateOf(appLock.requireDeviceAuthForPin) }

    var showAutoWipeDialog by remember { mutableStateOf(false) }
    var showCacheSizeDialog by remember { mutableStateOf(false) }
    var showAttachmentAgeDialog by remember { mutableStateOf(false) }
    var showBlockedPeersDialog by remember { mutableStateOf(false) }
    val blockedPeers by viewModel.blockedPeers.collectAsState()
    val connectionProfile by viewModel.connectionProfile.collectAsState()
    val bridgeStatus by viewModel.bridgeStatus.collectAsState()
    val relayNodesConfig by viewModel.relayNodesConfig.collectAsState()
    val autoWipeSummary = if (autoWipeDays <= 0) {
        "Авто-очистка при бездействии отключена"
    } else {
        "Полное удаление данных при бездействии: $autoWipeDays дн. (монотонный таймер)"
    }
    
    // Connectivity — persisted across settings screen open/close
    val meshPrefs = remember { context.getSharedPreferences("ada_mesh", android.content.Context.MODE_PRIVATE) }
    var meshEnabled by remember { mutableStateOf(meshPrefs.getBoolean("mesh_enabled", false)) }
    val localMeshManager = remember { LocalMeshManager.getInstance(context, viewModel.core) }
    var meshRadioStatus by remember { mutableStateOf(localMeshManager.getStatus()) }
    var showRadioMeshDialog by remember { mutableStateOf(false) }
    val bootstrapPrefs = remember { context.getSharedPreferences(AdaConfig.BOOTSTRAP_PREFS, android.content.Context.MODE_PRIVATE) }
    var customManifestUrl by remember { mutableStateOf(bootstrapPrefs.getString(AdaConfig.KEY_CUSTOM_MANIFEST_URL, "").orEmpty()) }
    var customManifestPublicKey by remember { mutableStateOf(bootstrapPrefs.getString(AdaConfig.KEY_CUSTOM_MANIFEST_PUBLIC_KEY, "").orEmpty()) }
    var showCustomBootstrapDialog by remember { mutableStateOf(false) }

    // PIN dialog state
    var showPinDialog    by remember { mutableStateOf(false) }
    var pinDialogMode    by remember { mutableStateOf(PinDialogMode.SET) } // SET | CHANGE | DISABLE_CONFIRM

    // Clean/Kill PIN dialog state
    var showCleanDialog  by remember { mutableStateOf(false) }
    var cleanDialogMode  by remember { mutableStateOf(ExtraDialogMode.SET) }
    var showKillDialog   by remember { mutableStateOf(false) }
    var killDialogMode   by remember { mutableStateOf(ExtraDialogMode.SET) }

    // Снэкбар
    val snackState = remember { SnackbarHostState() }

    // Аватарка
    val myAvatarIndex by viewModel.myAvatarIndex.collectAsState()
    var showAvatarPicker by remember { mutableStateOf(false) }

    // Recovery export
    var showRecoveryCodeDialog by remember { mutableStateOf(false) }
    var recoveryCode by remember { mutableStateOf("") }
    var showRecoveryDialog by remember { mutableStateOf(false) }
    var recoveryPassword by remember { mutableStateOf("") }
    var showRecoveryPassword by remember { mutableStateOf(false) }
    var pendingRecoveryPassword by remember { mutableStateOf<String?>(null) }

    fun reload() {
        pinEnabled      = appLock.isPinEnabled
        cleanPinEnabled = appLock.isCleanPinEnabled
        killPinEnabled  = appLock.isKillPinEnabled
        notifContent    = appLock.notificationShowContent
        allowScreenshots = appLock.allowScreenshots
    }

    // Zero pattern cells when the user leaves Settings to minimise in-memory exposure.
    LaunchedEffect(Unit) {
        viewModel.loadBridgeStatus()
        viewModel.refreshRelayNodes()
    }

    DisposableEffect(Unit) {
        onDispose { viewModel.zeroPatternCells() }
    }

    val exportRecoveryLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("application/octet-stream")
    ) { uri ->
        val password = pendingRecoveryPassword
        pendingRecoveryPassword = null
        if (uri == null || password == null) return@rememberLauncherForActivityResult
        scope.launch(Dispatchers.IO) {
            try {
                viewModel.exportRecoveryBundle(uri, password)
                withContext(Dispatchers.Main) {
                    snackState.showSnackbar(context.getString(R.string.recovery_export_saved))
                }
            } catch (e: Exception) {
                withContext(Dispatchers.Main) {
                    snackState.showSnackbar(
                        e.message ?: context.getString(R.string.recovery_export_failed)
                    )
                }
            }
        }
    }

    val meshPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { results ->
        val allGranted = results.values.all { it }
        val meshMgr = localMeshManager
        if (allGranted) {
            meshEnabled = true
            meshPrefs.edit().putBoolean("mesh_enabled", true).apply()
            MeshRadioForegroundService.start(context)
            meshRadioStatus = meshMgr.getStatus()
            scope.launch {
                val p2pOn = meshMgr.isWifiDirectActive
                val btOn = try {
                    (context.getSystemService(android.content.Context.BLUETOOTH_SERVICE)
                        as? android.bluetooth.BluetoothManager)?.adapter?.isEnabled == true
                } catch (e: Exception) { false }
                when {
                    !btOn && !p2pOn -> snackState.showSnackbar("Mesh готов. Включите Bluetooth или отключите точку доступа для Wi-Fi Direct")
                    !btOn -> snackState.showSnackbar("Mesh активен (Wi-Fi Direct). Включите Bluetooth для BLE-канала")
                    !p2pOn -> snackState.showSnackbar("Mesh активен (BLE). Wi-Fi Direct недоступен — активна точка доступа")
                    else -> snackState.showSnackbar("Mesh-сеть активирована (BLE + Wi-Fi Direct)")
                }
            }
        } else {
            meshEnabled = false
            meshPrefs.edit().putBoolean("mesh_enabled", false).apply()
            scope.launch { snackState.showSnackbar("Разрешения Bluetooth не предоставлены — mesh недоступен") }
        }
    }

    val ada = MaterialTheme.adaColors
    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            Column {
                TopAppBar(
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = MaterialTheme.colorScheme.background,
                        scrolledContainerColor = MaterialTheme.colorScheme.surface,
                        titleContentColor = MaterialTheme.colorScheme.onBackground,
                        navigationIconContentColor = MaterialTheme.colorScheme.onBackground,
                        actionIconContentColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    ),
                    title = {
                        Text(
                            text = stringResource(R.string.settings_title),
                            style = MaterialTheme.typography.titleLarge,
                        )
                    },
                    navigationIcon = {
                        IconButton(onClick = onBack) {
                            Icon(Icons.AutoMirrored.Outlined.ArrowBack, contentDescription = stringResource(R.string.button_back))
                        }
                    },
                )
                HorizontalDivider(thickness = 1.dp, color = ada.hairline)
            }
        },
        snackbarHost = { SnackbarHost(snackState) },
    ) { padding ->
        Column(
            modifier = Modifier
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 8.dp),
        ) {
            // ── Section: Avatar ──────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_avatar))
            SettingsRow(
                icon    = { OwnAvatar(index = myAvatarIndex, size = 32.dp) },
                title   = stringResource(R.string.settings_my_avatar),
                subtitle = stringResource(R.string.settings_my_avatar_desc),
                trailing = {
                    Icon(
                        Icons.Outlined.Edit,
                        contentDescription = "Изменить",
                        tint = MaterialTheme.colorScheme.primary,
                    )
                },
                onClick = { showAvatarPicker = true },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: App lock ──────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_lock))

            // PIN
            SettingsRow(
                icon    = { Icon(Icons.Outlined.Pin, contentDescription = null) },
                title   = if (pinEnabled) stringResource(R.string.settings_pin_set) else stringResource(R.string.settings_pin),
                subtitle = if (pinEnabled) stringResource(R.string.settings_pin_set_desc) else stringResource(R.string.settings_pin_unset_desc),
                trailing = {
                    if (pinEnabled) {
                        Icon(
                            Icons.Outlined.Edit,
                            contentDescription = "Изменить",
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    } else {
                        Switch(
                            checked = false,
                            onCheckedChange = {
                                if (patternCells != null) {
                                    pinDialogMode = PinDialogMode.SET
                                    showPinDialog = true
                                } else {
                                    scope.launch {
                                        snackState.showSnackbar(context.getString(R.string.settings_pin_need_pattern))
                                    }
                                }
                            },
                        )
                    }
                },
                onClick = {
                    if (pinEnabled) {
                        pinDialogMode = PinDialogMode.CHANGE
                        showPinDialog = true
                    } else if (patternCells != null) {
                        pinDialogMode = PinDialogMode.SET
                        showPinDialog = true
                    } else {
                        scope.launch {
                            snackState.showSnackbar(context.getString(R.string.settings_pin_need_pattern))
                        }
                    }
                },
            )

            if (pinEnabled) {
                TextButton(
                    onClick = {
                        pinDialogMode = PinDialogMode.DISABLE_CONFIRM
                        showPinDialog = true
                    },
                    modifier = Modifier.padding(start = 56.dp, bottom = 4.dp),
                ) {
                    Text(stringResource(R.string.settings_pin_disable), color = MaterialTheme.colorScheme.error)
                }
            }

            // Stage 2.1: Hardened PIN v2 & Zero-Secret-At-Rest controls
            SettingsRow(
                icon = { Icon(Icons.Outlined.Lock, contentDescription = null) },
                title = "Zero-Secret-At-Rest",
                subtitle = if (zeroSecretAtRest) {
                    "Ключи не сохраняются для фона (макс. защита; фоновые уведомления после перезагрузки отключены)"
                } else {
                    "Фоновый ключ в StrongBox/TEE с привязкой к разблокировке экрана (по умолчанию)"
                },
                trailing = {
                    Switch(
                        checked = zeroSecretAtRest,
                        onCheckedChange = {
                            viewModel.setZeroSecretAtRest(it)
                            zeroSecretAtRest = it
                        },
                    )
                },
                onClick = {
                    val next = !zeroSecretAtRest
                    viewModel.setZeroSecretAtRest(next)
                    zeroSecretAtRest = next
                },
            )

            if (!zeroSecretAtRest) {
                val bgExpiryLabel = when (bgKeyExpiryHours) {
                    0 -> "Отключено"
                    24 -> "24 часа"
                    72 -> "72 часа (по умолчанию)"
                    168 -> "7 дней"
                    else -> "${bgKeyExpiryHours} ч"
                }
                SettingsRow(
                    icon = { Icon(Icons.Outlined.Timer, contentDescription = null) },
                    title = "Авто-истечение фонового ключа",
                    subtitle = "Очищать фоновый ключ при бездействии: $bgExpiryLabel",
                    trailing = {},
                    onClick = {
                        val options = listOf(72, 24, 168, 0)
                        val next = options[(options.indexOf(bgKeyExpiryHours) + 1) % options.size]
                        viewModel.setBackgroundKeyExpiryHours(next)
                        bgKeyExpiryHours = next
                    },
                )
            }

            val recheckLabel = when (patternRecheckDays) {
                0 -> "Отключено"
                1 -> "Каждые 24 часа"
                3 -> "Каждые 3 дня"
                7 -> "Каждые 7 дней (по умолчанию)"
                else -> "Каждые $patternRecheckDays дн."
            }
            SettingsRow(
                icon = { Icon(Icons.Outlined.History, contentDescription = null) },
                title = "Перепроверка графического узора",
                subtitle = "Запрашивать 86-битный узор поверх PIN: $recheckLabel",
                trailing = {},
                onClick = {
                    val options = listOf(7, 3, 1, 0)
                    val next = options[(options.indexOf(patternRecheckDays) + 1) % options.size]
                    appLock.patternRecheckIntervalDays = next
                    patternRecheckDays = next
                },
            )

            SettingsRow(
                icon = { Icon(Icons.Outlined.Shield, contentDescription = null) },
                title = "Полный Wipe при переборе PIN",
                subtitle = if (wipeOnMaxPinFailures) {
                    "Высокий риск: после 10 ошибок PIN удалить ВСЕ данные безвозвратно"
                } else {
                    "По умолчанию: после ${appLock.pinCryptoShredThreshold} ошибок удалить только PIN-хранилище (переписка цела, вход по узору)"
                },
                trailing = {
                    Switch(
                        checked = wipeOnMaxPinFailures,
                        onCheckedChange = {
                            appLock.wipeOnMaxPinFailures = it
                            wipeOnMaxPinFailures = it
                        },
                    )
                },
                onClick = {
                    val next = !wipeOnMaxPinFailures
                    appLock.wipeOnMaxPinFailures = next
                    wipeOnMaxPinFailures = next
                },
            )

            SettingsRow(
                icon = { Icon(Icons.Outlined.Lock, contentDescription = null) },
                title = "Привязка PIN к блокировке экрана",
                subtitle = if (requireDeviceAuthPin) {
                    "Аппаратный якорь PIN требует системную биометрию/пароль (переустановите PIN для применения)"
                } else {
                    "Аппаратный якорь PIN защищён StrongBox/TEE + разблокированным экраном"
                },
                trailing = {
                    Switch(
                        checked = requireDeviceAuthPin,
                        onCheckedChange = {
                            appLock.requireDeviceAuthForPin = it
                            requireDeviceAuthPin = it
                        },
                    )
                },
                onClick = {
                    val next = !requireDeviceAuthPin
                    appLock.requireDeviceAuthForPin = next
                    requireDeviceAuthPin = next
                },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Notifications ──────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_notifications))
            SettingsRow(
                icon    = { Icon(Icons.Outlined.Notifications, contentDescription = null) },
                title   = stringResource(R.string.settings_notif_content),
                subtitle = stringResource(R.string.settings_notif_content_desc),
                trailing = {
                    Switch(
                        checked = notifContent,
                        onCheckedChange = {
                            appLock.notificationShowContent = it
                            notifContent = it
                        },
                    )
                },
                onClick = {
                    val newVal = !notifContent
                    appLock.notificationShowContent = newVal
                    notifContent = newVal
                },
            )

            SettingsRow(
                icon    = { Icon(Icons.Outlined.Visibility, contentDescription = null) },
                title   = stringResource(R.string.settings_screenshots),
                subtitle = stringResource(R.string.settings_screenshots_desc),
                trailing = {
                    Switch(
                        checked = allowScreenshots,
                        onCheckedChange = {
                            appLock.allowScreenshots = it
                            allowScreenshots = it
                            onScreenshotPolicyChange()
                        },
                    )
                },
                onClick = {
                    val newVal = !allowScreenshots
                    appLock.allowScreenshots = newVal
                    allowScreenshots = newVal
                    onScreenshotPolicyChange()
                },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Connectivity & Network ─────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_communication))
            val bridgesCount = bridgeStatus?.bridges?.size ?: 0
            val customRelaysCount = relayNodesConfig.customRelays.size
            SettingsRow(
                icon = { Icon(Icons.Outlined.Dns, contentDescription = null, tint = MaterialTheme.colorScheme.primary) },
                title = "Свои узлы, реле и профили связи",
                subtitle = "Профиль: $connectionProfile · мостов: $bridgesCount · своих реле: $customRelaysCount · QR-мастер",
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                    )
                },
                onClick = onOpenNodesAndRelays,
            )
            SettingsRow(
                icon    = { Icon(Icons.Outlined.Bluetooth, contentDescription = null) },
                title   = "Off-Grid Mesh Mode",
                subtitle = if (meshEnabled) {
                    if (meshRadioStatus.totalPeerCount > 0) {
                        stringResource(R.string.settings_mesh_diagnostics_subtitle_active, meshRadioStatus.totalPeerCount)
                    } else {
                        stringResource(R.string.settings_mesh_status_active)
                    }
                } else {
                    stringResource(R.string.settings_mesh_subtitle)
                },
                trailing = {
                    Switch(
                        checked = meshEnabled,
                        onCheckedChange = { isChecked ->
                            val meshMgr = localMeshManager
                            if (!isChecked) {
                                meshEnabled = false
                                meshPrefs.edit().putBoolean("mesh_enabled", false).apply()
                                MeshRadioForegroundService.stop(context)
                                meshRadioStatus = meshMgr.getStatus()
                            } else {
                                val required = buildList {
                                    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
                                        add(android.Manifest.permission.BLUETOOTH_SCAN)
                                        add(android.Manifest.permission.BLUETOOTH_ADVERTISE)
                                        add(android.Manifest.permission.BLUETOOTH_CONNECT)
                                    }
                                    if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.TIRAMISU) {
                                        add(android.Manifest.permission.NEARBY_WIFI_DEVICES)
                                    }
                                }
                                val missing = required.filter {
                                    context.checkSelfPermission(it) != android.content.pm.PackageManager.PERMISSION_GRANTED
                                }
                                if (missing.isNotEmpty()) {
                                    meshPermLauncher.launch(missing.toTypedArray())
                                } else {
                                    meshEnabled = true
                                    meshPrefs.edit().putBoolean("mesh_enabled", true).apply()
                                    MeshRadioForegroundService.start(context)
                                    meshRadioStatus = meshMgr.getStatus()
                                    scope.launch {
                                        val p2pOn = meshMgr.isWifiDirectActive
                                        val btOn = try {
                                            (context.getSystemService(android.content.Context.BLUETOOTH_SERVICE) as? android.bluetooth.BluetoothManager)?.adapter?.isEnabled == true
                                        } catch (e: Exception) { false }
                                        when {
                                            !btOn && !p2pOn -> snackState.showSnackbar("Mesh готов. Включите Bluetooth или отключите точку доступа для Wi-Fi Direct")
                                            !btOn -> snackState.showSnackbar("Mesh активен (Wi-Fi Direct). Включите Bluetooth для BLE-канала")
                                            !p2pOn -> snackState.showSnackbar("Mesh активен (BLE). Wi-Fi Direct недоступен — активна точка доступа")
                                            else -> snackState.showSnackbar("Mesh-сеть активирована (BLE + Wi-Fi Direct)")
                                        }
                                    }
                                }
                            }
                        },
                    )
                },
                onClick = {
                    val meshMgr = localMeshManager
                    if (meshEnabled) {
                        meshEnabled = false
                        meshPrefs.edit().putBoolean("mesh_enabled", false).apply()
                        MeshRadioForegroundService.stop(context)
                        meshRadioStatus = meshMgr.getStatus()
                    } else {
                        val required = buildList {
                            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
                                add(android.Manifest.permission.BLUETOOTH_SCAN)
                                add(android.Manifest.permission.BLUETOOTH_ADVERTISE)
                                add(android.Manifest.permission.BLUETOOTH_CONNECT)
                            }
                            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.TIRAMISU) {
                                add(android.Manifest.permission.NEARBY_WIFI_DEVICES)
                            }
                        }
                        val missing = required.filter {
                            context.checkSelfPermission(it) != android.content.pm.PackageManager.PERMISSION_GRANTED
                        }
                        if (missing.isNotEmpty()) {
                            meshPermLauncher.launch(missing.toTypedArray())
                        } else {
                            meshEnabled = true
                            meshPrefs.edit().putBoolean("mesh_enabled", true).apply()
                            MeshRadioForegroundService.start(context)
                            meshRadioStatus = meshMgr.getStatus()
                            scope.launch {
                                val p2pOn = meshMgr.isWifiDirectActive
                                val btOn = try {
                                    (context.getSystemService(android.content.Context.BLUETOOTH_SERVICE) as? android.bluetooth.BluetoothManager)?.adapter?.isEnabled == true
                                } catch (e: Exception) { false }
                                when {
                                    !btOn && !p2pOn -> snackState.showSnackbar("Mesh готов. Включите Bluetooth или отключите точку доступа для Wi-Fi Direct")
                                    !btOn -> snackState.showSnackbar("Mesh активен (Wi-Fi Direct). Включите Bluetooth для BLE-канала")
                                    !p2pOn -> snackState.showSnackbar("Mesh активен (BLE). Wi-Fi Direct недоступен — активна точка доступа")
                                    else -> snackState.showSnackbar("Mesh-сеть активирована (BLE + Wi-Fi Direct)")
                                }
                            }
                        }
                    }
                },
            )

            SettingsRow(
                icon = { Icon(Icons.Outlined.Tune, contentDescription = null) },
                title = stringResource(R.string.settings_mesh_diagnostics_title),
                subtitle = if (meshEnabled) {
                    stringResource(R.string.settings_mesh_diagnostics_subtitle_active, meshRadioStatus.totalPeerCount)
                } else {
                    stringResource(R.string.settings_mesh_diagnostics_subtitle_idle)
                },
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                },
                onClick = {
                    meshRadioStatus = localMeshManager.getStatus()
                    showRadioMeshDialog = true
                },
            )

            SettingsRow(
                icon = { Icon(Icons.Outlined.PhonelinkSetup, contentDescription = null) },
                title = "Привязать ПК",
                subtitle = "Войти в ADA на компьютере по локальной сети Wi-Fi (QR)",
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                },
                onClick = onLinkDesktop,
            )

            SettingsRow(
                icon = { Icon(Icons.Outlined.Block, contentDescription = null) },
                title = "Заблокированные контакты",
                subtitle = if (blockedPeers.isEmpty()) {
                    "Список пуст"
                } else {
                    "Заблокировано контактов: ${blockedPeers.size} (нажмите для управления)"
                },
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                },
                onClick = { showBlockedPeersDialog = true },
            )

            val bootstrapSubtitle = if (customManifestUrl.isBlank()) {
                stringResource(R.string.settings_custom_bootstrap_desc)
            } else {
                stringResource(R.string.settings_custom_bootstrap_configured, customManifestUrl)
            }
            SettingsRow(
                icon = { Icon(Icons.Outlined.Public, contentDescription = null) },
                title = stringResource(R.string.settings_custom_bootstrap),
                subtitle = bootstrapSubtitle,
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                },
                onClick = { showCustomBootstrapDialog = true },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Data & Retention ──────────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_data_retention))
            SettingsRow(
                icon = { Icon(Icons.Outlined.Timer, contentDescription = null) },
                title = stringResource(R.string.settings_auto_wipe),
                subtitle = autoWipeSummary,
                trailing = {},
                onClick = { showAutoWipeDialog = true },
            )
            SettingsRow(
                icon = { Icon(Icons.Outlined.Storage, contentDescription = null) },
                title = stringResource(R.string.settings_cache_limit),
                subtitle = stringResource(R.string.settings_cache_limit_desc) + " ($cacheSizeMb)",
                trailing = {},
                onClick = { showCacheSizeDialog = true },
            )
            SettingsRow(
                icon = { Icon(Icons.Outlined.History, contentDescription = null) },
                title = stringResource(R.string.settings_attachment_age),
                subtitle = stringResource(R.string.settings_attachment_age_desc) + " ($attachmentAgeDays)",
                trailing = {},
                onClick = { showAttachmentAgeDialog = true },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Clean PIN ────────────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_clean_pin))
            SettingsRow(
                icon    = { Icon(Icons.Outlined.Shield, contentDescription = null) },
                title   = if (cleanPinEnabled) stringResource(R.string.settings_clean_pin_active) else stringResource(R.string.settings_clean_pin),
                subtitle = if (cleanPinEnabled) {
                    "Активен (слот ADPV v2): открывает пустой фасад без удаления реальных данных и глушит фоновые уведомления."
                } else {
                    stringResource(R.string.settings_clean_pin_desc)
                },
                trailing = {
                    if (cleanPinEnabled) {
                        Icon(
                            Icons.Outlined.Edit,
                            contentDescription = "Изменить",
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    } else {
                        Switch(
                            checked = false,
                            onCheckedChange = {
                                cleanDialogMode = ExtraDialogMode.SET
                                showCleanDialog = true
                            },
                        )
                    }
                },
                onClick = {
                    if (cleanPinEnabled) {
                        cleanDialogMode = ExtraDialogMode.CHANGE
                        showCleanDialog = true
                    } else {
                        cleanDialogMode = ExtraDialogMode.SET
                        showCleanDialog = true
                    }
                },
            )
            if (cleanPinEnabled) {
                TextButton(
                    onClick = {
                        cleanDialogMode = ExtraDialogMode.DISABLE_CONFIRM
                        showCleanDialog = true
                    },
                    modifier = Modifier.padding(start = 56.dp, bottom = 4.dp),
                ) {
                    Text(stringResource(R.string.settings_clean_pin_disable), color = MaterialTheme.colorScheme.error)
                }
            }

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Kill PIN ──────────────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_kill_pin))
            SettingsRow(
                icon    = { Icon(Icons.Outlined.DeleteForever, contentDescription = null, tint = MaterialTheme.colorScheme.error) },
                title   = if (killPinEnabled) stringResource(R.string.settings_kill_pin_active) else stringResource(R.string.settings_kill_pin),
                subtitle = if (killPinEnabled) {
                    "Активен (слот ADPV v2): мгновенно запускает необратимый SecureWipe всех ключей Keystore, БД и кэша."
                } else {
                    stringResource(R.string.settings_kill_pin_desc)
                },
                trailing = {
                    if (killPinEnabled) {
                        Icon(
                            Icons.Outlined.Edit,
                            contentDescription = "Изменить",
                            tint = MaterialTheme.colorScheme.error,
                        )
                    } else {
                        Switch(
                            checked = false,
                            onCheckedChange = {
                                killDialogMode = ExtraDialogMode.SET
                                showKillDialog = true
                            },
                        )
                    }
                },
                onClick = {
                    if (killPinEnabled) {
                        killDialogMode = ExtraDialogMode.CHANGE
                        showKillDialog = true
                    } else {
                        killDialogMode = ExtraDialogMode.SET
                        showKillDialog = true
                    }
                },
            )
            if (killPinEnabled) {
                TextButton(
                    onClick = {
                        killDialogMode = ExtraDialogMode.DISABLE_CONFIRM
                        showKillDialog = true
                    },
                    modifier = Modifier.padding(start = 56.dp, bottom = 4.dp),
                ) {
                    Text(stringResource(R.string.settings_kill_pin_disable), color = MaterialTheme.colorScheme.error)
                }
            }

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Appearance ─────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_appearance))

            // Theme mode selector
            var showThemeDialog by remember { mutableStateOf(false) }
            val themeModeLabel = when (currentThemeMode) {
                ThemeMode.SYSTEM -> stringResource(R.string.settings_theme_system)
                ThemeMode.LIGHT  -> stringResource(R.string.settings_theme_light)
                ThemeMode.DARK   -> stringResource(R.string.settings_theme_dark)
            }
            SettingsRow(
                icon     = { Icon(Icons.Outlined.Palette, contentDescription = null, tint = MaterialTheme.colorScheme.primary) },
                title    = stringResource(R.string.settings_theme),
                subtitle = themeModeLabel,
                trailing = {
                    Icon(Icons.Outlined.ChevronRight, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                },
                onClick  = { showThemeDialog = true },
            )

            // Dynamic color toggle (Android 12+)
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
                SettingsRow(
                    icon     = { Icon(Icons.Outlined.ColorLens, contentDescription = null, tint = MaterialTheme.colorScheme.primary) },
                    title    = stringResource(R.string.settings_dynamic_color),
                    subtitle = stringResource(R.string.settings_dynamic_color_desc),
                    trailing = {
                        Switch(
                            checked = currentDynamicColor,
                            onCheckedChange = { onDynamicColorChange(it) },
                        )
                    },
                    onClick  = { onDynamicColorChange(!currentDynamicColor) },
                )
            }

            // Theme picker dialog
            if (showThemeDialog) {
                AlertDialog(
                    onDismissRequest = { showThemeDialog = false },
                    title = { Text(stringResource(R.string.settings_theme_dialog_title)) },
                    text = {
                        Column {
                            ThemeMode.entries.forEach { mode ->
                                val label = when (mode) {
                                    ThemeMode.SYSTEM -> stringResource(R.string.settings_theme_system)
                                    ThemeMode.LIGHT  -> stringResource(R.string.settings_theme_light)
                                    ThemeMode.DARK   -> stringResource(R.string.settings_theme_dark)
                                }
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .height(48.dp)
                                        .padding(horizontal = 8.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    RadioButton(
                                        selected = mode == currentThemeMode,
                                        onClick = {
                                            onThemeModeChange(mode)
                                            showThemeDialog = false
                                        },
                                    )
                                    Spacer(Modifier.width(8.dp))
                                    Text(label, style = MaterialTheme.typography.bodyLarge)
                                }
                            }
                        }
                    },
                    confirmButton = {
                        TextButton(onClick = { showThemeDialog = false }) {
                            Text(stringResource(R.string.button_cancel))
                        }
                    },
                )
            }

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Language ────────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_language))

            val languageOptions = remember {
                listOf(
                    "" to "System",       // tag "" = follow system
                    "ru" to "Русский",
                    "en" to "English",
                    "es" to "Español",
                    "fr" to "Français",
                )
            }
            val currentLangLabel = languageOptions.firstOrNull { it.first == currentLocaleTag }?.second
                ?: stringResource(R.string.settings_language_system)

            var showLangDialog by remember { mutableStateOf(false) }

            SettingsRow(
                icon     = { Icon(Icons.Outlined.Language, contentDescription = null, tint = MaterialTheme.colorScheme.primary) },
                title    = stringResource(R.string.settings_language),
                subtitle = currentLangLabel,
                trailing = {
                    Icon(Icons.Outlined.ChevronRight, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                },
                onClick  = { showLangDialog = true },
            )

            if (showLangDialog) {
                AlertDialog(
                    onDismissRequest = { showLangDialog = false },
                    title = { Text(stringResource(R.string.settings_language_dialog_title)) },
                    text = {
                        Column {
                            languageOptions.forEach { (tag, label) ->
                                Row(
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .height(48.dp)
                                        .padding(horizontal = 8.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                ) {
                                    RadioButton(
                                        selected = tag == currentLocaleTag,
                                        onClick = {
                                            onLocaleChange(tag)
                                            showLangDialog = false
                                        },
                                    )
                                    Spacer(Modifier.width(8.dp))
                                    Text(label, style = MaterialTheme.typography.bodyLarge)
                                }
                            }
                        }
                    },
                    confirmButton = {
                        TextButton(onClick = { showLangDialog = false }) {
                            Text(stringResource(R.string.button_cancel))
                        }
                    },
                )
            }

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Storage ─────────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_storage))
            run {
                var cacheBytes by remember { mutableStateOf(0L) }
                var cacheCleared by remember { mutableStateOf(false) }
                LaunchedEffect(cacheCleared) {
                    cacheBytes = withContext(Dispatchers.IO) { viewModel.getMediaCacheSize() }
                }
                val sizeText = remember(cacheBytes) { android.text.format.Formatter.formatShortFileSize(context, cacheBytes) }
                SettingsRow(
                    icon = { Icon(Icons.Outlined.FolderOpen, contentDescription = null) },
                    title = stringResource(R.string.settings_cache_label),
                    subtitle = stringResource(R.string.settings_cache_desc) + "\n" +
                        stringResource(R.string.settings_cache_size, sizeText),
                    trailing = {
                        TextButton(
                            onClick = {
                                scope.launch(Dispatchers.IO) {
                                    viewModel.clearMediaCache()
                                    cacheCleared = !cacheCleared
                                    withContext(Dispatchers.Main) {
                                        snackState.showSnackbar(context.getString(R.string.settings_cache_cleared))
                                    }
                                }
                            },
                            enabled = cacheBytes > 0,
                        ) {
                            Text(stringResource(R.string.settings_cache_clear))
                        }
                    },
                    onClick = {},
                )
            }

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: Recovery ───────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_recovery))
            SettingsRow(
                icon = { Icon(Icons.Outlined.Password, contentDescription = null) },
                title = stringResource(R.string.settings_recovery_code),
                subtitle = stringResource(R.string.settings_recovery_code_desc),
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                    )
                },
                onClick = {
                    try {
                        recoveryCode = viewModel.getRecoveryCode()
                        showRecoveryCodeDialog = true
                    } catch (e: Exception) {
                        scope.launch {
                            snackState.showSnackbar(
                                e.message ?: context.getString(R.string.recovery_import_failed)
                            )
                        }
                    }
                },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            SettingsRow(
                icon = { Icon(Icons.Outlined.Lock, contentDescription = null) },
                title = stringResource(R.string.settings_recovery_export),
                subtitle = stringResource(R.string.settings_recovery_export_desc),
                trailing = {
                    Icon(
                        Icons.Outlined.ChevronRight,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                    )
                },
                onClick = {
                    recoveryPassword = ""
                    showRecoveryPassword = false
                    showRecoveryDialog = true
                },
            )

            HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

            // ── Section: About (V-31) ───────────────────────────────────────────
            SectionLabel(stringResource(R.string.settings_section_about))
            ListItem(
                headlineContent = { Text("ADA Messenger", fontWeight = FontWeight.Medium) },
                supportingContent = {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(
                            stringResource(R.string.settings_about_desc),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            "v${BuildConfig.VERSION_NAME} (build ${BuildConfig.VERSION_CODE})",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                },
                leadingContent = {
                    Icon(
                        Icons.Outlined.Info,
                        contentDescription = null,
                        tint = MaterialTheme.colorScheme.primary,
                    )
                },
            )
            Spacer(Modifier.height(24.dp))
        }
    }

    // ── PIN dialog ─────────────────────────────────────────────────────────
    if (showPinDialog) {
        PinSetDialog(
            mode        = pinDialogMode,
            patternCells = patternCells,
            appLock     = appLock,
            onDismiss   = { showPinDialog = false },
            onSuccess   = { msg ->
                showPinDialog = false
                reload()
                scope.launch { snackState.showSnackbar(msg) }
            },
        )
    }
    // ── Clean PIN dialog ───────────────────────────────────────────────
    if (showCleanDialog) {
        ExtraPinDialog(
            mode      = cleanDialogMode,
            title     = stringResource(R.string.settings_clean_pin),
            appLock   = appLock,
            isKill    = false,
            onDismiss = { showCleanDialog = false },
            onSuccess = { msg ->
                showCleanDialog = false
                reload()
                scope.launch { snackState.showSnackbar(msg) }
            },
        )
    }

    // ── Kill PIN dialog ──────────────────────────────────────────────────
    if (showKillDialog) {
        ExtraPinDialog(
            mode      = killDialogMode,
            title     = stringResource(R.string.settings_kill_pin),
            appLock   = appLock,
            isKill    = true,
            onDismiss = { showKillDialog = false },
            onSuccess = { msg ->
                showKillDialog = false
                reload()
                scope.launch { snackState.showSnackbar(msg) }
            },
        )
    }

    // ── Avatar picker dialog ─────────────────────────────────────────────
    if (showAvatarPicker) {
        AvatarPickerDialog(
            currentIndex = myAvatarIndex,
            onSelect = { index ->
                viewModel.setMyAvatarIndex(index)
                showAvatarPicker = false
            },
            onDismiss = { showAvatarPicker = false },
        )
    }

    if (showBlockedPeersDialog) {
        AlertDialog(
            onDismissRequest = { showBlockedPeersDialog = false },
            title = { Text("Заблокированные контакты") },
            text = {
                if (blockedPeers.isEmpty()) {
                    Text(
                        "Нет заблокированных контактов.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        blockedPeers.forEach { peerId ->
                            val alias = viewModel.getContactAlias(peerId)
                            Row(
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween,
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Text(
                                    text = alias.ifBlank { peerId.take(14) + "…" },
                                    style = MaterialTheme.typography.bodyMedium,
                                    modifier = Modifier.weight(1f),
                                )
                                TextButton(
                                    onClick = {
                                        viewModel.unblockPeer(peerId)
                                        scope.launch { snackState.showSnackbar("Контакт разблокирован") }
                                    },
                                ) {
                                    Text("Разблокировать")
                                }
                            }
                        }
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { showBlockedPeersDialog = false }) {
                    Text(stringResource(R.string.button_close))
                }
            },
        )
    }

    if (showRecoveryDialog) {
        AlertDialog(
            onDismissRequest = { showRecoveryDialog = false },
            title = { Text(stringResource(R.string.recovery_export_dialog_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.recovery_export_dialog_text),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = recoveryPassword,
                        onValueChange = { recoveryPassword = it },
                        label = { Text(stringResource(R.string.recovery_password_label)) },
                        supportingText = {
                            Text(stringResource(R.string.recovery_password_hint))
                        },
                        singleLine = true,
                        visualTransformation = if (showRecoveryPassword) {
                            VisualTransformation.None
                        } else {
                            PasswordVisualTransformation()
                        },
                        trailingIcon = {
                            IconButton(onClick = { showRecoveryPassword = !showRecoveryPassword }) {
                                Icon(
                                    if (showRecoveryPassword) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                                    contentDescription = null,
                                )
                            }
                        },
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        pendingRecoveryPassword = recoveryPassword
                        showRecoveryDialog = false
                        exportRecoveryLauncher.launch("ada-recovery.adarec")
                    },
                    enabled = recoveryPassword.length >= 8,
                ) {
                    Text(stringResource(R.string.button_export))
                }
            },
            dismissButton = {
                TextButton(onClick = { showRecoveryDialog = false }) {
                    Text(stringResource(R.string.button_cancel))
                }
            },
        )
    }

    if (showRecoveryCodeDialog) {
        AlertDialog(
            onDismissRequest = { showRecoveryCodeDialog = false },
            title = { Text(stringResource(R.string.recovery_code_dialog_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    Text(
                        stringResource(R.string.recovery_code_dialog_text),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    SelectionContainer {
                        Surface(
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(12.dp),
                            color = MaterialTheme.colorScheme.secondaryContainer,
                        ) {
                            Text(
                                text = recoveryCode,
                                modifier = Modifier.padding(16.dp),
                                style = MaterialTheme.typography.titleMedium,
                                color = MaterialTheme.colorScheme.onSecondaryContainer,
                            )
                        }
                    }
                }
            },
            confirmButton = {
                Button(
                    onClick = {
                        clipboardManager.setText(AnnotatedString(recoveryCode))
                        scope.launch {
                            snackState.showSnackbar(context.getString(R.string.recovery_code_copied))
                        }
                    },
                ) {
                    Text(stringResource(R.string.button_copy))
                }
            },
            dismissButton = {
                TextButton(onClick = { showRecoveryCodeDialog = false }) {
                    Text(stringResource(R.string.button_close))
                }
            },
        )
    }

    if (showRadioMeshDialog) {
        RadioMeshSettingsDialog(
            meshManager = localMeshManager,
            isMeshRunning = meshEnabled,
            onDismiss = {
                showRadioMeshDialog = false
                meshRadioStatus = localMeshManager.getStatus()
            },
        )
    }

    if (showCustomBootstrapDialog) {
        var dialogManifestUrl by remember(customManifestUrl) { mutableStateOf(customManifestUrl) }
        var dialogPublicKey by remember(customManifestPublicKey) { mutableStateOf(customManifestPublicKey) }
        val trimmedManifestUrl = dialogManifestUrl.trim()
        val canImport = trimmedManifestUrl.startsWith("https://") || trimmedManifestUrl.startsWith("http://")
        AlertDialog(
            onDismissRequest = { showCustomBootstrapDialog = false },
            title = { Text(stringResource(R.string.settings_custom_bootstrap_dialog_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Text(
                        stringResource(R.string.settings_custom_bootstrap_dialog_desc),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = dialogManifestUrl,
                        onValueChange = { dialogManifestUrl = it },
                        label = { Text(stringResource(R.string.settings_custom_bootstrap_url_label)) },
                        supportingText = { Text(stringResource(R.string.settings_custom_bootstrap_url_hint)) },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next),
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    OutlinedTextField(
                        value = dialogPublicKey,
                        onValueChange = { dialogPublicKey = it },
                        label = { Text(stringResource(R.string.settings_custom_bootstrap_key_label)) },
                        supportingText = { Text(stringResource(R.string.settings_custom_bootstrap_key_hint)) },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Text, imeAction = ImeAction.Done),
                        minLines = 2,
                        maxLines = 3,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    TextButton(
                        onClick = {
                            bootstrapPrefs.edit()
                                .remove(AdaConfig.KEY_CUSTOM_MANIFEST_URL)
                                .remove(AdaConfig.KEY_CUSTOM_MANIFEST_PUBLIC_KEY)
                                .apply()
                            customManifestUrl = ""
                            customManifestPublicKey = ""
                            dialogManifestUrl = ""
                            dialogPublicKey = ""
                            scope.launch { snackState.showSnackbar(context.getString(R.string.settings_custom_bootstrap_cleared)) }
                        },
                        enabled = customManifestUrl.isNotBlank() || customManifestPublicKey.isNotBlank(),
                    ) {
                        Text(stringResource(R.string.button_clear))
                    }
                }
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        val url = dialogManifestUrl.trim()
                        val key = dialogPublicKey.trim()
                        bootstrapPrefs.edit()
                            .putString(AdaConfig.KEY_CUSTOM_MANIFEST_URL, url)
                            .putString(AdaConfig.KEY_CUSTOM_MANIFEST_PUBLIC_KEY, key)
                            .apply()
                        customManifestUrl = url
                        customManifestPublicKey = key
                        scope.launch {
                            val result = viewModel.importCustomBridgeBootstrap(url, key)
                            snackState.showSnackbar(
                                if (result.success) {
                                    context.getString(R.string.settings_custom_bootstrap_saved)
                                } else {
                                    result.error ?: context.getString(R.string.bridge_manifest_import_failed)
                                }
                            )
                        }
                        showCustomBootstrapDialog = false
                    },
                    enabled = canImport,
                ) {
                    Text(stringResource(R.string.bridge_manifest_import_confirm))
                }
            },
            dismissButton = {
                TextButton(onClick = { showCustomBootstrapDialog = false }) {
                    Text(stringResource(R.string.button_cancel))
                }
            },
        )
    }

    if (showAutoWipeDialog) {
        var input by remember { mutableStateOf(autoWipeDays.toString()) }
        var error by remember { mutableStateOf<String?>(null) }
        val autoWipeErrorMsg = stringResource(R.string.settings_auto_wipe_dialog_error)
        AlertDialog(
            onDismissRequest = { showAutoWipeDialog = false },
            title = { Text(stringResource(R.string.settings_auto_wipe)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(stringResource(R.string.settings_auto_wipe_dialog_hint))
                    OutlinedTextField(
                        value = input,
                        onValueChange = {
                            input = it.filter(Char::isDigit)
                            error = null
                        },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        singleLine = true,
                    )
                    error?.let {
                        Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                    }
                }
            },
            confirmButton = {
                Button(onClick = {
                    val parsed = input.toIntOrNull()
                    if (parsed == null) {
                        error = autoWipeErrorMsg
                        return@Button
                    }
                    appLock.autoWipeDays = parsed
                    autoWipeDays = parsed
                    showAutoWipeDialog = false
                }) { Text(stringResource(R.string.button_save)) }
            },
            dismissButton = {
                TextButton(onClick = { showAutoWipeDialog = false }) { Text(stringResource(R.string.button_cancel)) }
            }
        )
    }
    
    if (showCacheSizeDialog) {
        var input by remember { mutableStateOf(cacheSizeMb.toString()) }
        AlertDialog(
            onDismissRequest = { showCacheSizeDialog = false },
            title = { Text(stringResource(R.string.settings_cache_limit)) },
            text = {
                OutlinedTextField(
                    value = input,
                    onValueChange = { input = it },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    singleLine = true,
                )
            },
            confirmButton = {
                Button(onClick = {
                    input.toIntOrNull()?.let {
                        appLock.cacheSizeMb = it
                        cacheSizeMb = it
                    }
                    showCacheSizeDialog = false
                }) { Text(stringResource(R.string.button_save)) }
            },
            dismissButton = {
                TextButton(onClick = { showCacheSizeDialog = false }) { Text(stringResource(R.string.button_cancel)) }
            }
        )
    }
    
    if (showAttachmentAgeDialog) {
        var input by remember { mutableStateOf(attachmentAgeDays.toString()) }
        AlertDialog(
            onDismissRequest = { showAttachmentAgeDialog = false },
            title = { Text(stringResource(R.string.settings_attachment_age)) },
            text = {
                OutlinedTextField(
                    value = input,
                    onValueChange = { input = it },
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                    singleLine = true,
                )
            },
            confirmButton = {
                Button(onClick = {
                    input.toIntOrNull()?.let {
                        appLock.attachmentAgeDays = it
                        attachmentAgeDays = it
                    }
                    showAttachmentAgeDialog = false
                }) { Text(stringResource(R.string.button_save)) }
            },
            dismissButton = {
                TextButton(onClick = { showAttachmentAgeDialog = false }) { Text(stringResource(R.string.button_cancel)) }
            }
        )
    }
}

// ── PIN dialog ────────────────────────────────────────────────────────────────

private enum class PinDialogMode { SET, CHANGE, DISABLE_CONFIRM }

@Composable
private fun PinSetDialog(
    mode: PinDialogMode,
    patternCells: ByteArray?,
    appLock: com.ada.messenger.core.AppLockManager,
    onDismiss: () -> Unit,
    onSuccess: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()

    var currentPin  by remember { mutableStateOf("") }
    var newPin      by remember { mutableStateOf("") }
    var confirmPin  by remember { mutableStateOf("") }
    var errorMsg    by remember { mutableStateOf<String?>(null) }
    var showCurrent by remember { mutableStateOf(false) }
    var showNew     by remember { mutableStateOf(false) }
    var showConfirm by remember { mutableStateOf(false) }
    var allowAlpha  by remember { mutableStateOf(appLock.isAlphanumericPin) }
    var allowWeak4  by remember { mutableStateOf(false) }
    var saving      by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = {
            Text(
                when (mode) {
                    PinDialogMode.SET             -> stringResource(R.string.settings_pin_dialog_set)
                    PinDialogMode.CHANGE          -> stringResource(R.string.settings_pin_dialog_change)
                    PinDialogMode.DISABLE_CONFIRM -> stringResource(R.string.settings_pin_dialog_disable)
                },
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (mode == PinDialogMode.DISABLE_CONFIRM) {
                    // Ask to confirm current PIN before disabling
                    Text(stringResource(R.string.settings_pin_enter_current))
                    PinTextField(
                        value = currentPin,
                        onValueChange = { if (it.length <= 64) currentPin = it },
                        label = stringResource(R.string.settings_pin_label_current),
                        showText = showCurrent,
                        onToggleShow = { showCurrent = !showCurrent },
                        alphanumeric = appLock.isAlphanumericPin || allowAlpha,
                    )
                } else {
                    Text(
                        "Рекомендуется 6–12 цифр или буквенно-цифровой пароль (от 6 символов).",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(checked = allowAlpha, onCheckedChange = { allowAlpha = it })
                        Text("Буквенно-цифровой пароль", style = MaterialTheme.typography.bodySmall)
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
                    if (mode == PinDialogMode.CHANGE) {
                        PinTextField(
                            value = currentPin,
                            onValueChange = { if (it.length <= 64) currentPin = it },
                            label = stringResource(R.string.settings_pin_label_current),
                            showText = showCurrent,
                            onToggleShow = { showCurrent = !showCurrent },
                            alphanumeric = appLock.isAlphanumericPin || allowAlpha,
                        )
                        Spacer(Modifier.height(4.dp))
                    }
                    PinTextField(
                        value = newPin,
                        onValueChange = {
                            val filtered = if (allowAlpha) it else it.filter(Char::isDigit)
                            val cap = if (allowAlpha) 64 else 12
                            if (filtered.length <= cap) newPin = filtered
                        },
                        label = stringResource(R.string.settings_pin_label_new),
                        showText = showNew,
                        onToggleShow = { showNew = !showNew },
                        alphanumeric = allowAlpha,
                    )
                    PinTextField(
                        value = confirmPin,
                        onValueChange = {
                            val filtered = if (allowAlpha) it else it.filter(Char::isDigit)
                            val cap = if (allowAlpha) 64 else 12
                            if (filtered.length <= cap) confirmPin = filtered
                        },
                        label = stringResource(R.string.settings_pin_label_repeat),
                        showText = showConfirm,
                        onToggleShow = { showConfirm = !showConfirm },
                        alphanumeric = allowAlpha,
                    )
                }

                errorMsg?.let {
                    Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
            }
        },
        confirmButton = {
            Button(
                enabled = !saving,
                onClick = {
                scope.launch {
                    if (saving) return@launch
                    saving = true
                    errorMsg = null
                    try {
                    when (mode) {
                        PinDialogMode.DISABLE_CONFIRM -> {
                            val valid = withContext(Dispatchers.IO) {
                                appLock.verifyPinFast(currentPin)
                            }
                            if (!valid) {
                                errorMsg = "Неверный PIN"
                                saving = false
                                return@launch
                            }
                            withContext(Dispatchers.IO) { appLock.disablePin() }
                            saving = false
                            onSuccess("PIN отключён")
                        }
                        PinDialogMode.CHANGE -> {
                            val check = withContext(Dispatchers.IO) {
                                appLock.validatePinStrength(newPin, allowLegacy4Digit = allowWeak4 && !allowAlpha)
                            }
                            if (!check.valid) { errorMsg = check.reason ?: "Ненадёжный PIN"; saving = false; return@launch }
                            if (newPin != confirmPin) { errorMsg = "PIN-коды не совпадают"; saving = false; return@launch }
                            val cells = withContext(Dispatchers.IO) {
                                appLock.decryptCellsWithPin(currentPin)
                            } ?: run { errorMsg = "Неверный текущий PIN"; saving = false; return@launch }
                            withContext(Dispatchers.IO) {
                                appLock.enablePin(newPin, cells, allowLegacy4Digit = allowWeak4 && !allowAlpha)
                            }
                            cells.fill(0)
                            saving = false
                            onSuccess("PIN v2 изменён (ADPV3)")
                        }
                        PinDialogMode.SET -> {
                            val check = withContext(Dispatchers.IO) {
                                appLock.validatePinStrength(newPin, allowLegacy4Digit = allowWeak4 && !allowAlpha)
                            }
                            if (!check.valid) { errorMsg = check.reason ?: "Ненадёжный PIN"; saving = false; return@launch }
                            if (newPin != confirmPin) { errorMsg = "PIN-коды не совпадают"; saving = false; return@launch }
                            val sourceCells = patternCells ?: run { errorMsg = "Нет данных — войдите по узору"; saving = false; return@launch }
                            val cells = sourceCells.copyOf()
                            withContext(Dispatchers.IO) {
                                appLock.enablePin(newPin, cells, allowLegacy4Digit = allowWeak4 && !allowAlpha)
                            }
                            cells.fill(0)
                            saving = false
                            onSuccess("PIN v2 установлен (ADPV3)")
                        }
                    }
                    } catch (e: Exception) {
                        errorMsg = e.message ?: "Ошибка сохранения PIN"
                        saving = false
                    }
                }
            }
            ) {
                if (saving) {
                    CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                } else {
                    Text(stringResource(R.string.button_save))
                }
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.button_cancel)) }
        },
        shape = MaterialTheme.shapes.medium,
    )
}

@Composable
private fun PinTextField(
    value: String,
    onValueChange: (String) -> Unit,
    label: String,
    showText: Boolean,
    onToggleShow: () -> Unit,
    alphanumeric: Boolean = false,
) {
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        label = { Text(label) },
        singleLine = true,
        keyboardOptions = KeyboardOptions(
            keyboardType = if (alphanumeric) KeyboardType.Password else KeyboardType.NumberPassword,
            imeAction    = ImeAction.Next,
        ),
        visualTransformation = if (showText) VisualTransformation.None else PasswordVisualTransformation(),
        trailingIcon = {
            IconButton(onClick = onToggleShow) {
                Icon(
                    if (showText) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                    contentDescription = null,
                )
            }
        },
        modifier = Modifier.fillMaxWidth(),
    )
}

// ── UI helpers ────────────────────────────────────────────────────────────────

// Refined editorial section header
@Composable
private fun SectionLabel(text: String) {
    Text(
        text = text.uppercase(),
        style = MaterialTheme.typography.labelSmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
        fontWeight = FontWeight.SemiBold,
        letterSpacing = 1.sp,
        modifier = Modifier.padding(start = 6.dp, top = 18.dp, bottom = 6.dp),
    )
}

// Crisp hairline-bordered settings card row with tinted icon badge
@Composable
private fun SettingsRow(
    icon: @Composable () -> Unit,
    title: String,
    subtitle: String,
    trailing: @Composable () -> Unit,
    onClick: () -> Unit,
) {
    val ada = MaterialTheme.adaColors
    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 3.dp),
        shape = RoundedCornerShape(14.dp),
        color = ada.cardSurface,
        border = BorderStroke(1.dp, ada.hairline),
        tonalElevation = 0.dp,
    ) {
        ListItem(
            headlineContent = {
                Text(
                    text = title,
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.onSurface,
                )
            },
            supportingContent = {
                Text(
                    text = subtitle,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            },
            leadingContent = {
                Box(
                    modifier = Modifier
                        .size(36.dp)
                        .clip(RoundedCornerShape(10.dp))
                        .background(MaterialTheme.colorScheme.surfaceVariant),
                    contentAlignment = Alignment.Center,
                ) {
                    CompositionLocalProvider(LocalContentColor provides MaterialTheme.colorScheme.primary) {
                        icon()
                    }
                }
            },
            trailingContent = trailing,
            colors = ListItemDefaults.colors(containerColor = Color.Transparent),
            modifier = Modifier
                .fillMaxWidth()
                .clickable(onClick = onClick),
        )
    }
}

// ── Clean / Kill PIN dialog ───────────────────────────────────────────────────

private enum class ExtraDialogMode { SET, CHANGE, DISABLE_CONFIRM }

/**
 * Reusable dialog for setting/changing/disabling a Clean PIN or Kill PIN.
 * [isKill] == true → Kill PIN (uses [AppLockManager.enableKillPin] / [verifyKillPin] / [disableKillPin])
 * [isKill] == false → Clean PIN
 */
@Composable
private fun ExtraPinDialog(
    mode: ExtraDialogMode,
    title: String,
    appLock: com.ada.messenger.core.AppLockManager,
    isKill: Boolean,
    onDismiss: () -> Unit,
    onSuccess: (String) -> Unit,
) {
    val scope = rememberCoroutineScope()

    var mainPin     by remember { mutableStateOf("") }
    var otherPin    by remember { mutableStateOf("") }
    var newPin      by remember { mutableStateOf("") }
    var confirmPin  by remember { mutableStateOf("") }
    var errorMsg    by remember { mutableStateOf<String?>(null) }
    var showMain    by remember { mutableStateOf(false) }
    var showOther   by remember { mutableStateOf(false) }
    var showNew     by remember { mutableStateOf(false) }
    var showConfirm by remember { mutableStateOf(false) }
    var allowAlpha  by remember { mutableStateOf(appLock.isAlphanumericPin) }
    var saving      by remember { mutableStateOf(false) }

    val otherEnabled = if (isKill) appLock.isCleanPinEnabled else appLock.isKillPinEnabled
    val otherLabel = if (isKill) "Текущий Clean PIN (чтобы сохранить)" else "Текущий Kill PIN (чтобы сохранить)"

    AlertDialog(
        onDismissRequest = onDismiss,
        title = {
            Text(
                when (mode) {
                    ExtraDialogMode.SET             -> "Установить $title"
                    ExtraDialogMode.CHANGE          -> "Изменить $title"
                    ExtraDialogMode.DISABLE_CONFIRM -> "Отключить $title"
                },
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!appLock.isPinEnabled) {
                    Text(
                        "Сначала включите основной PIN v2, чтобы настроить $title (единое 3-слотовое хранилище ADPV3).",
                        color = MaterialTheme.colorScheme.error,
                        style = MaterialTheme.typography.bodySmall,
                    )
                } else {
                    Text(
                        "Для пересборки 3-слотового ADPV3-хранилища подтвердите основной PIN:",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    PinTextField(
                        value = mainPin,
                        onValueChange = { if (it.length <= 64) mainPin = it },
                        label = "Основной PIN",
                        showText = showMain,
                        onToggleShow = { showMain = !showMain },
                        alphanumeric = appLock.isAlphanumericPin || allowAlpha,
                    )
                    if (otherEnabled) {
                        PinTextField(
                            value = otherPin,
                            onValueChange = { if (it.length <= 64) otherPin = it },
                            label = otherLabel,
                            showText = showOther,
                            onToggleShow = { showOther = !showOther },
                            alphanumeric = appLock.isAlphanumericPin || allowAlpha,
                        )
                    }
                    if (mode != ExtraDialogMode.DISABLE_CONFIRM) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = allowAlpha, onCheckedChange = { allowAlpha = it })
                            Text("Буквенно-цифровой пароль", style = MaterialTheme.typography.bodySmall)
                        }
                        PinTextField(
                            value = newPin,
                            onValueChange = {
                                val filtered = if (allowAlpha) it else it.filter(Char::isDigit)
                                val cap = if (allowAlpha) 64 else 12
                                if (filtered.length <= cap) newPin = filtered
                            },
                            label = "Новый $title (от 6 символов)",
                            showText = showNew,
                            onToggleShow = { showNew = !showNew },
                            alphanumeric = allowAlpha,
                        )
                        PinTextField(
                            value = confirmPin,
                            onValueChange = {
                                val filtered = if (allowAlpha) it else it.filter(Char::isDigit)
                                val cap = if (allowAlpha) 64 else 12
                                if (filtered.length <= cap) confirmPin = filtered
                            },
                            label = stringResource(R.string.settings_pin_label_repeat),
                            showText = showConfirm,
                            onToggleShow = { showConfirm = !showConfirm },
                            alphanumeric = allowAlpha,
                        )
                    }
                }
                errorMsg?.let {
                    Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
            }
        },
        confirmButton = {
            Button(
                enabled = !saving && appLock.isPinEnabled,
                onClick = {
                    scope.launch {
                        if (saving) return@launch
                        saving = true
                        errorMsg = null
                        try {
                            val cells = withContext(Dispatchers.IO) {
                                appLock.decryptCellsWithPin(mainPin)
                            } ?: run {
                                errorMsg = "Неверный основной PIN"
                                saving = false
                                return@launch
                            }
                            try {
                                val preservedOther = otherPin.takeIf { it.isNotBlank() }
                                if (mode == ExtraDialogMode.DISABLE_CONFIRM) {
                                    withContext(Dispatchers.IO) {
                                        appLock.enablePinBundle(
                                            realPin = mainPin,
                                            patternCells = cells,
                                            cleanPin = if (isKill) preservedOther else null,
                                            killPin = if (isKill) null else preservedOther,
                                            allowLegacy4Digit = true,
                                        )
                                    }
                                    saving = false
                                    onSuccess("$title отключён (слот заменён на фиктивный)")
                                } else {
                                    val check = withContext(Dispatchers.IO) {
                                        appLock.validatePinStrength(newPin, allowLegacy4Digit = false)
                                    }
                                    if (!check.valid) {
                                        errorMsg = check.reason ?: "Ненадёжный PIN"
                                        saving = false
                                        return@launch
                                    }
                                    if (newPin != confirmPin) {
                                        errorMsg = "PIN-коды не совпадают"
                                        saving = false
                                        return@launch
                                    }
                                    withContext(Dispatchers.IO) {
                                        appLock.enablePinBundle(
                                            realPin = mainPin,
                                            patternCells = cells,
                                            cleanPin = if (isKill) preservedOther else newPin,
                                            killPin = if (isKill) newPin else preservedOther,
                                            allowLegacy4Digit = true,
                                        )
                                    }
                                    saving = false
                                    onSuccess(if (mode == ExtraDialogMode.CHANGE) "$title изменён (ADPV3)" else "$title установлен (ADPV3)")
                                }
                            } finally {
                                cells.fill(0)
                            }
                        } catch (e: Exception) {
                            errorMsg = e.message ?: "Ошибка обновления ADPV3-хранилища"
                            saving = false
                        }
                    }
                },
            ) {
                if (saving) {
                    CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                } else {
                    Text(stringResource(R.string.button_save))
                }
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.button_cancel)) }
        },
        shape = MaterialTheme.shapes.medium,
    )
}

@Composable
fun RadioMeshSettingsDialog(
    meshManager: LocalMeshManager,
    isMeshRunning: Boolean,
    onDismiss: () -> Unit,
) {
    var status by remember { mutableStateOf(meshManager.getStatus()) }
    var codedPhyPref by remember { mutableStateOf(meshManager.isCodedPhyEnabled) }
    var wifiAwarePref by remember { mutableStateOf(meshManager.isWifiAwareEnabled) }
    var dtnRelayPref by remember { mutableStateOf(meshManager.isDtnRelayEnabled) }

    LaunchedEffect(Unit) {
        while (true) {
            status = meshManager.getStatus()
            kotlinx.coroutines.delay(1500)
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    Icons.Outlined.Tune,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.padding(end = 8.dp),
                )
                Text(
                    text = stringResource(R.string.settings_mesh_dialog_title),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.Bold,
                )
            }
        },
        text = {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .verticalScroll(rememberScrollState()),
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                // 1. Статус радиоэфира
                Surface(
                    color = if (isMeshRunning) MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.4f)
                            else MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.5f),
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(modifier = Modifier.padding(12.dp)) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(
                                modifier = Modifier
                                    .size(10.dp)
                                    .background(
                                        color = if (isMeshRunning) Color(0xFF4CAF50) else Color.Gray,
                                        shape = RoundedCornerShape(5.dp),
                                    ),
                            )
                            Spacer(Modifier.width(8.dp))
                            Text(
                                text = if (isMeshRunning) stringResource(R.string.settings_mesh_status_active)
                                       else stringResource(R.string.settings_mesh_status_idle),
                                style = MaterialTheme.typography.labelLarge,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurface,
                            )
                        }
                        if (isMeshRunning) {
                            Spacer(Modifier.height(6.dp))
                            Text(
                                text = stringResource(
                                    R.string.settings_mesh_peers_summary,
                                    status.totalPeerCount,
                                    status.blePeerCount,
                                    status.wifiAwarePeerCount,
                                    status.wifiDirectPeerCount,
                                ),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            Text(
                                text = "Энергопрофиль: ${status.batteryTier.label}" +
                                    if (status.isNanDatapathActive) " • Wi-Fi Aware Datapath (>50 КБ)" else "",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                            if (status.capabilities.detectedSidelinkInterface != null) {
                                Text(
                                    text = "5G Sidelink (PC5 — только телеметрия): ${status.capabilities.detectedSidelinkInterface}",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            }
                        }
                    }
                }

                // 2. Аппаратные возможности чипсетов
                Text(
                    text = stringResource(R.string.settings_mesh_hardware_header),
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.primary,
                    fontWeight = FontWeight.Bold,
                )

                CapabilityItem(
                    label = stringResource(R.string.settings_mesh_cap_ble_coded),
                    supported = status.capabilities.isBleCodedPhySupported,
                )
                CapabilityItem(
                    label = stringResource(R.string.settings_mesh_cap_l2cap),
                    supported = status.capabilities.isL2capCoCSupported,
                )
                CapabilityItem(
                    label = stringResource(R.string.settings_mesh_cap_wifi_aware),
                    supported = status.capabilities.isWifiAwareSupported,
                )
                CapabilityItem(
                    label = stringResource(R.string.settings_mesh_cap_wifi_direct),
                    supported = status.capabilities.isWifiDirectSupported,
                )
                CapabilityItem(
                    label = "5G Sidelink (PC5 — только телеметрия/диагностика)",
                    supported = status.capabilities.detectedSidelinkInterface != null,
                )

                HorizontalDivider(modifier = Modifier.padding(vertical = 4.dp))

                // 3. Тонкие настройки радиоканалов
                Text(
                    text = stringResource(R.string.settings_mesh_preferences_header),
                    style = MaterialTheme.typography.titleSmall,
                    color = MaterialTheme.colorScheme.primary,
                    fontWeight = FontWeight.Bold,
                )

                RadioPreferenceRow(
                    title = stringResource(R.string.settings_mesh_pref_coded_phy),
                    desc = stringResource(R.string.settings_mesh_pref_coded_phy_desc),
                    checked = codedPhyPref,
                    enabled = status.capabilities.isBleCodedPhySupported,
                    onCheckedChange = {
                        codedPhyPref = it
                        meshManager.setCodedPhyEnabled(it)
                    },
                )

                RadioPreferenceRow(
                    title = stringResource(R.string.settings_mesh_pref_wifi_aware),
                    desc = stringResource(R.string.settings_mesh_pref_wifi_aware_desc),
                    checked = wifiAwarePref,
                    enabled = status.capabilities.isWifiAwareSupported,
                    onCheckedChange = {
                        wifiAwarePref = it
                        meshManager.setWifiAwareEnabled(it)
                    },
                )

                RadioPreferenceRow(
                    title = stringResource(R.string.settings_mesh_pref_dtn_relay),
                    desc = stringResource(R.string.settings_mesh_pref_dtn_relay_desc),
                    checked = dtnRelayPref,
                    enabled = true,
                    onCheckedChange = {
                        dtnRelayPref = it
                        meshManager.setDtnRelayEnabled(it)
                    },
                )
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text(stringResource(R.string.button_close))
            }
        },
        shape = MaterialTheme.shapes.large,
    )
}

@Composable
private fun CapabilityItem(label: String, supported: Boolean) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurface,
            modifier = Modifier.weight(1f),
        )
        Row(verticalAlignment = Alignment.CenterVertically) {
            Icon(
                imageVector = if (supported) Icons.Outlined.CheckCircle else Icons.Outlined.Cancel,
                contentDescription = null,
                tint = if (supported) Color(0xFF4CAF50) else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.5f),
                modifier = Modifier.size(16.dp),
            )
            Spacer(Modifier.width(4.dp))
            Text(
                text = if (supported) stringResource(R.string.settings_mesh_cap_supported)
                       else stringResource(R.string.settings_mesh_cap_unsupported),
                style = MaterialTheme.typography.labelSmall,
                color = if (supported) Color(0xFF4CAF50) else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.7f),
            )
        }
    }
}

@Composable
private fun RadioPreferenceRow(
    title: String,
    desc: String,
    checked: Boolean,
    enabled: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clickable(enabled = enabled) { onCheckedChange(!checked) }
            .padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f)) {
            Text(
                text = title,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
                color = if (enabled) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.38f),
            )
            Text(
                text = desc,
                style = MaterialTheme.typography.bodySmall,
                color = if (enabled) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.38f),
            )
        }
        Switch(
            checked = checked,
            onCheckedChange = onCheckedChange,
            enabled = enabled,
        )
    }
}

