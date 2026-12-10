package com.ada.messenger.ui.screens

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import com.ada.messenger.ui.theme.adaColors
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.ErrorOutline
import androidx.compose.material.icons.filled.ExpandLess
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.material.icons.filled.NetworkCheck
import androidx.compose.material.icons.filled.QrCode2
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Security
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import com.ada.messenger.R
import com.ada.messenger.core.AdaCoreViewModel
import com.ada.messenger.core.NodeOnboardingHelper
import com.ada.messenger.ui.components.QrCodeImage
import kotlinx.coroutines.launch

// ─────────────────────────────────────────────────────────────────────────────
// BridgeScreen — censorship-resistance and bridge configuration
// Navigation destination: "bridge"
// ─────────────────────────────────────────────────────────────────────────────

private data class ModeInfo(val key: String, val labelRes: Int, val descRes: Int)
private data class ProfileInfo(val key: String, val labelRes: Int, val descRes: Int)

private val CONNECTION_PROFILES = listOf(
    ProfileInfo("auto", R.string.bridge_profile_auto, R.string.bridge_profile_auto_desc),
    ProfileInfo("normal", R.string.bridge_profile_normal, R.string.bridge_profile_normal_desc),
    ProfileInfo("mobile_saver", R.string.bridge_profile_mobile_saver, R.string.bridge_profile_mobile_saver_desc),
    ProfileInfo("censored_light", R.string.bridge_profile_censored_light, R.string.bridge_profile_censored_light_desc),
    ProfileInfo("censored_heavy", R.string.bridge_profile_censored_heavy, R.string.bridge_profile_censored_heavy_desc),
    ProfileInfo("allowlist_only", R.string.bridge_profile_allowlist_only, R.string.bridge_profile_allowlist_only_desc),
    ProfileInfo("incident_safe", R.string.bridge_profile_incident_safe, R.string.bridge_profile_incident_safe_desc),
)

private val MODES = listOf(
    ModeInfo("auto",      R.string.bridge_mode_auto,      R.string.bridge_mode_auto_desc),
    ModeInfo("none",      R.string.bridge_mode_none,      R.string.bridge_mode_none_desc),
    ModeInfo("padding",   R.string.bridge_mode_padding,   R.string.bridge_mode_padding_desc),
    ModeInfo("shaping",   R.string.bridge_mode_shaping,   R.string.bridge_mode_shaping_desc),
    ModeInfo("websocket", R.string.bridge_mode_websocket, R.string.bridge_mode_websocket_desc),
    ModeInfo("fronting",  R.string.bridge_mode_fronting,  R.string.bridge_mode_fronting_desc),
)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun BridgeScreen(
    viewModel: AdaCoreViewModel,
    onBack: () -> Unit = {},
    onOpenManifestQrScanner: () -> Unit = {},
) {

    val bridgeStatus   by viewModel.bridgeStatus.collectAsState()
    val connectionProfile by viewModel.connectionProfile.collectAsState()
    val censorshipLevel by viewModel.censorshipLevel.collectAsState()
    val bridgeImportNotice by viewModel.bridgeImportNotice.collectAsState()
    val relayNodesConfig by viewModel.relayNodesConfig.collectAsState()
    val turnSettings by viewModel.turnSettings.collectAsState()
    val trustedPublishers by viewModel.trustedManifestPublishers.collectAsState()
    val pendingNodeBundle by viewModel.pendingNodeBundle.collectAsState()

    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val snackbarHostState = remember { SnackbarHostState() }

    var showAddDialog  by remember { mutableStateOf(false) }
    var newBridgeLine  by remember { mutableStateOf("") }
    var showExportBundleDialog by remember { mutableStateOf(false) }
    var showSelfHostGuide by remember { mutableStateOf(false) }
    var showManifestImportDialog by remember { mutableStateOf(false) }
    var manifestImportText by remember { mutableStateOf("") }
    var manifestTrustedKey by remember { mutableStateOf("") }
    var manifestSourceLabel by remember { mutableStateOf("") }

    val manualSourceLabel = stringResource(R.string.bridge_manifest_import_source_manual)
    val fileSourceLabel = stringResource(R.string.bridge_manifest_import_source_file)
    val readFailedLabel = stringResource(R.string.bridge_manifest_import_read_failed)
    val filePicker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            scope.launch {
                val text = viewModel.readTextFromUri(uri)
                if (text == null) {
                    snackbarHostState.showSnackbar(readFailedLabel)
                } else {
                    manifestImportText = text
                    manifestSourceLabel = uri.lastPathSegment?.substringAfterLast('/')?.ifBlank { fileSourceLabel } ?: fileSourceLabel
                    showManifestImportDialog = true
                }
            }
        }
    }

    LaunchedEffect(Unit) {
        viewModel.loadBridgeStatus()
        viewModel.refreshRelayNodes()
        viewModel.refreshTrustedManifestPublishers()
        viewModel.detectCensorship()
    }

    LaunchedEffect(bridgeImportNotice) {
        val notice = bridgeImportNotice ?: return@LaunchedEffect
        snackbarHostState.showSnackbar(notice.message)
        viewModel.clearBridgeImportNotice()
    }

    val ada = MaterialTheme.adaColors
    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        snackbarHost = { SnackbarHost(snackbarHostState) },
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
                            text = stringResource(R.string.bridge_title),
                            style = MaterialTheme.typography.titleLarge,
                        )
                    },
                    navigationIcon = {
                        IconButton(onClick = onBack) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = stringResource(R.string.button_back))
                        }
                    },
                )
                HorizontalDivider(thickness = 1.dp, color = ada.hairline)
            }
        },
        floatingActionButton = {
            FloatingActionButton(
                onClick = { showAddDialog = true },
                shape = RoundedCornerShape(16.dp),
                containerColor = MaterialTheme.colorScheme.primary,
                contentColor = MaterialTheme.colorScheme.onPrimary,
            ) {
                Icon(Icons.Default.Add, contentDescription = stringResource(R.string.bridge_add_button))
            }
        }
    ) { padding ->
        LazyColumn(
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
        ) {
            // ── Unified Nodes & Relays Onboarding Wizard (Author-Independence UX) ──
            item {
                NodesAndRelaysWizardCard(
                    onScanQr = onOpenManifestQrScanner,
                    onOpenExportBundle = { showExportBundleDialog = true },
                    onSmartAdd = { parsed ->
                        when (parsed) {
                            is NodeOnboardingHelper.ParsedNodeInput.Bundle -> {
                                viewModel.queuePendingNodeBundle(NodeOnboardingHelper.encodeBundleUri(parsed.bundle))
                            }
                            is NodeOnboardingHelper.ParsedNodeInput.BridgeLine -> {
                                viewModel.addBridge(parsed.normalizedLine)
                                scope.launch { snackbarHostState.showSnackbar("Мост добавлен: ${parsed.host}:${parsed.port}") }
                            }
                            is NodeOnboardingHelper.ParsedNodeInput.DerpRelay -> {
                                scope.launch {
                                    val ok = viewModel.addRelayNode(parsed.url)
                                    snackbarHostState.showSnackbar(
                                        if (ok) "DERP-реле добавлено: ${parsed.url}"
                                        else "Реле отклонено (нужен публичный https:// домен)"
                                    )
                                }
                            }
                            is NodeOnboardingHelper.ParsedNodeInput.TurnServer -> {
                                val updated = turnSettings.copy(
                                    customTurnUrl = parsed.url,
                                    customTurnUsername = parsed.username.ifBlank { turnSettings.customTurnUsername },
                                    customTurnCredential = parsed.credential.ifBlank { turnSettings.customTurnCredential },
                                )
                                viewModel.updateTurnSettings(updated)
                                scope.launch { snackbarHostState.showSnackbar("Свой TURN сохранён: ${parsed.url}") }
                            }
                            is NodeOnboardingHelper.ParsedNodeInput.SignedManifest -> {
                                viewModel.importBridgeManifestFromText(
                                    input = parsed.rawInput,
                                    trustedPublicKeyHex = "",
                                    sourceHint = manualSourceLabel,
                                )
                            }
                            is NodeOnboardingHelper.ParsedNodeInput.PublisherKey -> {
                                viewModel.addTrustedManifestPublisher(parsed.keyHex) { ok ->
                                    scope.launch {
                                        snackbarHostState.showSnackbar(
                                            if (ok) "Издатель добавлен в список доверенных"
                                            else "Неверный ключ издателя"
                                        )
                                    }
                                }
                            }
                            is NodeOnboardingHelper.ParsedNodeInput.Invalid -> {
                                scope.launch { snackbarHostState.showSnackbar(parsed.reason) }
                            }
                        }
                    },
                )
            }

            // ── Concise Self-Hosting Cheat-Sheet ─────────────────────────
            item {
                SelfHostingCheatSheetCard(
                    expanded = showSelfHostGuide,
                    onToggle = { showSelfHostGuide = !showSelfHostGuide },
                    onCopyCommand = { label, cmd ->
                        val cm = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                        cm.setPrimaryClip(android.content.ClipData.newPlainText(label, cmd))
                        scope.launch { snackbarHostState.showSnackbar("Скопировано: $label") }
                    },
                )
            }

            // ── Tip card ─────────────────────────────────────────────────
            item {
                Card(
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.secondaryContainer),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(modifier = Modifier.padding(12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Icon(Icons.Outlined.Info, contentDescription = null, tint = MaterialTheme.colorScheme.onSecondaryContainer, modifier = Modifier.size(20.dp))
                        Text(
                            stringResource(R.string.bridge_tip),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSecondaryContainer,
                        )
                    }
                }
            }

            // ── Censorship level card ────────────────────────────────────
            item {
                CensorshipCard(level = censorshipLevel) {
                    viewModel.detectCensorship()
                }
            }

            item {
                ConnectionProfileSelector(
                    currentProfile = connectionProfile,
                    onProfileSelected = { viewModel.setConnectionProfile(it) },
                )
            }

            item {
                val profileForcesRelayOnly = connectionProfile in listOf(
                    "censored_heavy", "allowlist_only", "incident_safe"
                )
                RelayOnlyCard(
                    enabled = bridgeStatus?.relayOnly ?: false,
                    locked = profileForcesRelayOnly,
                    onToggle = { viewModel.setRelayOnly(it) }
                )
            }

            item {
                RuntimeStatusCard(status = bridgeStatus)
            }

            item {
                CustomDerpRelaysCard(
                    config = relayNodesConfig,
                    onAddRelay = { url ->
                        scope.launch {
                            val ok = viewModel.addRelayNode(url)
                            snackbarHostState.showSnackbar(
                                if (ok) "DERP-реле добавлено: $url" else "Неверный URL реле (нужен https:// домен, без IP/localhost)"
                            )
                        }
                    },
                    onRemoveRelay = { url ->
                        viewModel.removeRelayNode(url) { ok ->
                            scope.launch {
                                if (!ok) snackbarHostState.showSnackbar("Нельзя удалить последнее реле при отключённых стандартных n0")
                            }
                        }
                    },
                    onToggleDefaultN0 = { enabled ->
                        viewModel.setUseDefaultRelays(enabled) { ok ->
                            scope.launch {
                                if (!ok) snackbarHostState.showSnackbar("Сначала добавьте хотя бы одно своё DERP-реле")
                            }
                        }
                    },
                )
            }

            item {
                WebRtcTurnSettingsCard(
                    settings = turnSettings,
                    onSave = { updated ->
                        viewModel.updateTurnSettings(updated)
                        scope.launch { snackbarHostState.showSnackbar("Настройки TURN сохранены") }
                    },
                )
            }

            item {
                ManifestImportCard(
                    onPasteOrLink = {
                        manifestImportText = ""
                        manifestSourceLabel = manualSourceLabel
                        showManifestImportDialog = true
                    },
                    onPickFile = {
                        filePicker.launch(arrayOf("application/json", "text/*", "*/*"))
                    },
                    onScanQr = onOpenManifestQrScanner,
                )
            }

            item {
                TrustedManifestPublishersCard(
                    publishers = trustedPublishers,
                    onAddPublisher = { keyHex ->
                        viewModel.addTrustedManifestPublisher(keyHex) { ok ->
                            scope.launch {
                                snackbarHostState.showSnackbar(
                                    if (ok) "Издатель добавлен в список доверенных"
                                    else "Неверный ключ издателя (нужно 64 hex-символа)"
                                )
                            }
                        }
                    },
                    onRevokePublisher = { keyHex ->
                        viewModel.removeTrustedManifestPublisher(keyHex) { ok ->
                            scope.launch {
                                snackbarHostState.showSnackbar(
                                    if (ok) "Издатель отозван, его мосты удалены"
                                    else "Не удалось отозвать издателя"
                                )
                            }
                        }
                    },
                )
            }

            // ── Mode selector ────────────────────────────────────────────
            item {
                ModeSelector(
                    currentMode = bridgeStatus?.mode ?: "auto",
                    onModeSelected = { viewModel.setBridgeMode(it) }
                )
            }

            // ── Bridge list ──────────────────────────────────────────────
            item {
                Text(stringResource(R.string.bridge_bridges_title), style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
            }

            val bridges = bridgeStatus?.bridges ?: emptyList()
            if (bridges.isEmpty()) {
                item {
                    Text(
                        stringResource(R.string.bridge_no_bridges),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                }
            } else {
                items(bridges) { bridgeObj ->
                    BridgeRow(
                        address = bridgeObj.optString("address", "unknown"),
                        protocol = bridgeObj.optString("protocol", ""),
                        reachable = bridgeObj.optBoolean("reachable")
                    )
                }
            }
        }
    }

    // ── Add Bridge dialog ────────────────────────────────────────────────────
    if (showAddDialog) {
        AlertDialog(
            onDismissRequest = { showAddDialog = false; newBridgeLine = "" },
            title = { Text(stringResource(R.string.bridge_add_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.bridge_add_example),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                    OutlinedTextField(
                        value = newBridgeLine,
                        onValueChange = { newBridgeLine = it },
                        label = { Text(stringResource(R.string.bridge_add_hint)) },
                        modifier = Modifier.fillMaxWidth(),
                        singleLine = false,
                        maxLines = 4,
                    )
                }
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        if (newBridgeLine.isNotBlank() && newBridgeLine.length <= 512) {
                            viewModel.addBridge(newBridgeLine.trim())
                        }
                        showAddDialog = false
                        newBridgeLine = ""
                    },
                    enabled = newBridgeLine.isNotBlank() && newBridgeLine.length <= 512,
                ) { Text(stringResource(R.string.bridge_add_button)) }
            },
            dismissButton = {
                TextButton(onClick = { showAddDialog = false; newBridgeLine = "" }) {
                    Text(stringResource(R.string.button_cancel))
                }
            }
        )
    }

    if (showManifestImportDialog) {
        AlertDialog(
            onDismissRequest = {
                showManifestImportDialog = false
                manifestImportText = ""
                manifestSourceLabel = ""
            },
            title = { Text(stringResource(R.string.bridge_manifest_import_dialog_title)) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        stringResource(R.string.bridge_manifest_import_desc),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    if (manifestSourceLabel.isNotBlank()) {
                        Text(
                            stringResource(R.string.bridge_manifest_import_loaded_from, manifestSourceLabel),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    OutlinedTextField(
                        value = manifestImportText,
                        onValueChange = { manifestImportText = it },
                        label = { Text(stringResource(R.string.bridge_manifest_import_input_label)) },
                        supportingText = {
                            Text(stringResource(R.string.bridge_manifest_import_input_hint))
                        },
                        modifier = Modifier.fillMaxWidth(),
                        minLines = 5,
                        maxLines = 8,
                    )
                    OutlinedTextField(
                        value = manifestTrustedKey,
                        onValueChange = { manifestTrustedKey = it },
                        label = { Text(stringResource(R.string.bridge_manifest_import_key_label)) },
                        supportingText = {
                            Text(stringResource(R.string.bridge_manifest_import_key_hint))
                        },
                        modifier = Modifier.fillMaxWidth(),
                        minLines = 2,
                        maxLines = 3,
                    )
                }
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        val ok = viewModel.importBridgeManifestFromText(
                            input = manifestImportText,
                            trustedPublicKeyHex = manifestTrustedKey,
                            sourceHint = manifestSourceLabel.ifBlank { manualSourceLabel },
                        )
                        if (ok) {
                            showManifestImportDialog = false
                            manifestImportText = ""
                            manifestTrustedKey = ""
                            manifestSourceLabel = ""
                        }
                    },
                    enabled = manifestImportText.isNotBlank(),
                ) {
                    Text(stringResource(R.string.bridge_manifest_import_confirm))
                }
            },
            dismissButton = {
                TextButton(onClick = {
                    showManifestImportDialog = false
                    manifestImportText = ""
                    manifestTrustedKey = ""
                    manifestSourceLabel = ""
                }) {
                    Text(stringResource(R.string.button_cancel))
                }
            },
        )
    }

    // ── Export My Nodes & Relays Bundle QR Dialog ────────────────────────────
    if (showExportBundleDialog) {
        var bundleLabel by remember { mutableStateOf("Мои узлы ADA") }
        var includeTurnCreds by remember { mutableStateOf(false) }
        val bundleUri = remember(bundleLabel, includeTurnCreds, bridgeStatus, relayNodesConfig, turnSettings) {
            viewModel.exportCurrentNodeBundleUri(bundleLabel, includeTurnCreds)
        }
        val decodedPreview = remember(bundleUri) { NodeOnboardingHelper.decodeBundleUri(bundleUri) }
        AlertDialog(
            onDismissRequest = { showExportBundleDialog = false },
            title = { Text("Поделиться связкой узлов (QR)") },
            text = {
                Column(
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        "Друзья и семья смогут подключить ваши мосты, DERP-реле и TURN за 1 скан QR-кода — без зависимости от автора.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = bundleLabel,
                        onValueChange = { bundleLabel = it },
                        label = { Text("Название связки") },
                        singleLine = true,
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (turnSettings.hasCustomTurn) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Text("Включить логин/пароль TURN", style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                            Switch(checked = includeTurnCreds, onCheckedChange = { includeTurnCreds = it })
                        }
                    }
                    if (decodedPreview == null || decodedPreview.isEmpty()) {
                        Text(
                            "Сначала добавьте хотя бы один свой мост, DERP-реле, TURN или URL манифеста.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                        )
                    } else {
                        QrCodeImage(
                            content = bundleUri,
                            size = 220.dp,
                            modifier = Modifier.align(Alignment.CenterHorizontally),
                        )
                        Text(
                            text = "Внутри: мостов ${decodedPreview.bridges.size} · DERP ${decodedPreview.derpRelays.size}" +
                                (if (decodedPreview.turn != null) " · TURN" else "") +
                                (if (!decodedPreview.manifestUrl.isNullOrBlank()) " · Манифест" else ""),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            },
            dismissButton = {
                if (decodedPreview != null && !decodedPreview.isEmpty()) {
                    TextButton(
                        onClick = {
                            val cm = context.getSystemService(android.content.Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                            cm.setPrimaryClip(android.content.ClipData.newPlainText("ADA Node Bundle", bundleUri))
                            scope.launch { snackbarHostState.showSnackbar("Ссылка ada://node-bundle скопирована") }
                        },
                    ) {
                        Icon(Icons.Default.ContentCopy, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(Modifier.width(4.dp))
                        Text("Копировать ссылку")
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = { showExportBundleDialog = false }) {
                    Text(stringResource(R.string.button_close))
                }
            },
        )
    }

    // ── Import Node Bundle Trust Preview Dialog ──────────────────────────────
    pendingNodeBundle?.let { bundle ->
        var importBridges by remember(bundle) { mutableStateOf(bundle.bridges.isNotEmpty()) }
        var importDerp by remember(bundle) { mutableStateOf(bundle.derpRelays.isNotEmpty()) }
        var importTurn by remember(bundle) { mutableStateOf(bundle.turn != null) }
        var importManifest by remember(bundle) { mutableStateOf(!bundle.manifestUrl.isNullOrBlank() || !bundle.manifestKeyHex.isNullOrBlank()) }
        AlertDialog(
            onDismissRequest = { viewModel.dismissPendingNodeBundle() },
            title = { Text(bundle.label.ifBlank { "Импорт связки узлов и реле" }) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Surface(
                        color = MaterialTheme.colorScheme.errorContainer,
                        shape = MaterialTheme.shapes.small,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = "⚠️ Предупреждение о доверии: оператор этих узлов видит метаданные подключения (IP и время сессий), но не содержание E2EE-сообщений. Применяйте связки только от знакомых операторов или комьюнити.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onErrorContainer,
                            modifier = Modifier.padding(10.dp),
                        )
                    }
                    if (bundle.bridges.isNotEmpty()) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = importBridges, onCheckedChange = { importBridges = it })
                            Column {
                                Text("Мосты (${bundle.bridges.size})", fontWeight = FontWeight.Medium)
                                bundle.bridges.take(3).forEach {
                                    Text(it.take(54), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                }
                            }
                        }
                    }
                    if (bundle.derpRelays.isNotEmpty()) {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = importDerp, onCheckedChange = { importDerp = it })
                            Column {
                                Text("DERP-реле (${bundle.derpRelays.size})", fontWeight = FontWeight.Medium)
                                bundle.derpRelays.take(3).forEach {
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
                    onClick = {
                        viewModel.applyNodeBundle(
                            bundle = bundle,
                            includeBridges = importBridges,
                            includeDerp = importDerp,
                            includeTurn = importTurn,
                            includeManifest = importManifest,
                        )
                    },
                    enabled = importBridges || importDerp || importTurn || importManifest,
                ) {
                    Text("Применить связку")
                }
            },
            dismissButton = {
                TextButton(onClick = { viewModel.dismissPendingNodeBundle() }) {
                    Text(stringResource(R.string.button_cancel))
                }
            },
        )
    }
}

@Composable
private fun NodesAndRelaysWizardCard(
    onScanQr: () -> Unit,
    onOpenExportBundle: () -> Unit,
    onSmartAdd: (NodeOnboardingHelper.ParsedNodeInput) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var smartInput by remember { mutableStateOf("") }
    var probing by remember { mutableStateOf(false) }
    var probeResult by remember { mutableStateOf<NodeOnboardingHelper.NodeProbeResult?>(null) }
    val parsed = remember(smartInput) {
        if (smartInput.isBlank()) null else NodeOnboardingHelper.parseSmartInput(smartInput)
    }
    val detectedBadge = when (parsed) {
        is NodeOnboardingHelper.ParsedNodeInput.Bundle -> "📦 Связка узлов (${parsed.bundle.totalItems})"
        is NodeOnboardingHelper.ParsedNodeInput.BridgeLine -> "🌉 Мост (${parsed.protocol}: ${parsed.host}:${parsed.port})"
        is NodeOnboardingHelper.ParsedNodeInput.DerpRelay -> "🛰️ DERP-реле (${parsed.host})"
        is NodeOnboardingHelper.ParsedNodeInput.TurnServer -> "📞 TURN-сервер (${parsed.host}:${parsed.port})"
        is NodeOnboardingHelper.ParsedNodeInput.SignedManifest -> "📜 Подписанный манифест"
        is NodeOnboardingHelper.ParsedNodeInput.PublisherKey -> "🔑 Ed25519 ключ издателя"
        is NodeOnboardingHelper.ParsedNodeInput.Invalid -> "⚠️ Формат не распознан"
        null -> null
    }

    Card(
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.35f)),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                "Свои узлы и реле — быстрый мастер",
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.Bold,
            )
            Text(
                "Вставьте любую строку: мост (websocket/obfs4/fronting), https:// DERP-реле, turns:// TURN, манифест, ключ издателя или связку ada://node-bundle. Мастер сам определит тип и проверит доступность до сохранения.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedTextField(
                value = smartInput,
                onValueChange = {
                    smartInput = it
                    probeResult = null
                },
                label = { Text("Умная вставка (мост / DERP / TURN / QR-связка)") },
                placeholder = { Text("https://derp.example.org или ada://node-bundle?data=...") },
                minLines = 2,
                maxLines = 4,
                modifier = Modifier.fillMaxWidth(),
            )
            detectedBadge?.let { badge ->
                Text(
                    text = "Распознано: $badge",
                    style = MaterialTheme.typography.labelMedium,
                    color = if (parsed is NodeOnboardingHelper.ParsedNodeInput.Invalid) {
                        MaterialTheme.colorScheme.error
                    } else {
                        MaterialTheme.colorScheme.primary
                    },
                )
            }
            probeResult?.let { res ->
                Surface(
                    color = if (res.ok) Color(0xFF1B5E20).copy(alpha = 0.14f) else MaterialTheme.colorScheme.errorContainer,
                    shape = MaterialTheme.shapes.small,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = (if (res.ok) "✅ " else "❌ ") + res.diagnostic,
                        style = MaterialTheme.typography.bodySmall,
                        color = if (res.ok) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.padding(10.dp),
                    )
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                OutlinedButton(
                    onClick = {
                        val target = parsed ?: return@OutlinedButton
                        probing = true
                        probeResult = null
                        scope.launch {
                            probeResult = NodeOnboardingHelper.probeParsedInput(target)
                            probing = false
                        }
                    },
                    enabled = parsed != null && parsed !is NodeOnboardingHelper.ParsedNodeInput.Invalid && !probing,
                    modifier = Modifier.weight(1f),
                ) {
                    if (probing) {
                        CircularProgressIndicator(modifier = Modifier.size(16.dp), strokeWidth = 2.dp)
                    } else {
                        Icon(Icons.Default.NetworkCheck, contentDescription = null, modifier = Modifier.size(18.dp))
                    }
                    Spacer(Modifier.width(6.dp))
                    Text("Проверить")
                }
                Button(
                    onClick = {
                        val target = parsed ?: return@Button
                        onSmartAdd(target)
                        smartInput = ""
                        probeResult = null
                    },
                    enabled = parsed != null && parsed !is NodeOnboardingHelper.ParsedNodeInput.Invalid,
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(Icons.Default.Add, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("Добавить")
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                FilledTonalButton(
                    onClick = onScanQr,
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(Icons.Default.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("Сканировать QR")
                }
                OutlinedButton(
                    onClick = onOpenExportBundle,
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(Icons.Default.QrCode2, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text("Поделиться QR")
                }
            }
        }
    }
}

@Composable
private fun SelfHostingCheatSheetCard(
    expanded: Boolean,
    onToggle: () -> Unit,
    onCopyCommand: (String, String) -> Unit,
) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.fillMaxWidth().clickable { onToggle() },
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Как поднять свой узел за 5 минут", fontWeight = FontWeight.Bold)
                    Text(
                        "Полная автономность без серверов автора: VPS-мост, свой Cloudflare Worker, DERP и TURN.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Icon(
                    imageVector = if (expanded) Icons.Default.ExpandLess else Icons.Default.ExpandMore,
                    contentDescription = null,
                )
            }
            if (expanded) {
                HorizontalDivider()
                Text("1. Свой VPS-мост (ada-bridge-node):", fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.bodySmall)
                val bridgeCmd = "cargo run --release --bin ada-bridge-node -- --listen 0.0.0.0:443 --hostname bridge.example.org"
                Text(bridgeCmd, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.labelSmall)
                TextButton(onClick = { onCopyCommand("ada-bridge-node", bridgeCmd) }) {
                    Text("Копировать команду")
                }

                Text("2. Свой Cloudflare Worker (BYO-аккаунт):", fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.bodySmall)
                val workerCmd = "cd cf-workers && npx wrangler deploy"
                Text(workerCmd, fontFamily = FontFamily.Monospace, style = MaterialTheme.typography.labelSmall)
                TextButton(onClick = { onCopyCommand("Cloudflare Worker", workerCmd) }) {
                    Text("Копировать команду")
                }

                Text("3. Свой DERP-реле / TURN (coturn):", fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.bodySmall)
                Text(
                    "Разверните iroh-relay / derper на HTTPS-домене (https://derp.example.org) и при желании coturn (turns:turn.example.org:5349), затем добавьте их выше и поделитесь QR-связкой с близкими.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun ManifestImportCard(
    onPasteOrLink: () -> Unit,
    onPickFile: () -> Unit,
    onScanQr: () -> Unit,
) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Text(
                stringResource(R.string.bridge_manifest_import_title),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
            )
            Text(
                stringResource(R.string.bridge_manifest_import_desc),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            OutlinedButton(onClick = onPasteOrLink, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.bridge_manifest_import_paste_button))
            }
            OutlinedButton(onClick = onPickFile, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.bridge_manifest_import_file_button))
            }
            OutlinedButton(onClick = onScanQr, modifier = Modifier.fillMaxWidth()) {
                Text(stringResource(R.string.bridge_manifest_import_qr_button))
            }
        }
    }
}

@Composable
private fun RuntimeStatusCard(status: com.ada.messenger.core.BridgeStatus?) {
    val stackText = when (status?.transportStack) {
        "iroh_only" -> stringResource(R.string.bridge_runtime_stack_iroh_only)
        "iroh_bridge_mailbox" -> stringResource(R.string.bridge_runtime_stack_iroh_bridge_mailbox)
        else -> stringResource(R.string.bridge_runtime_unknown)
    }
    val routeVisibilityText = when (status?.routeGranularity) {
        "iroh_live_or_offline_queue" -> stringResource(R.string.bridge_runtime_visibility_iroh_live_or_offline_queue)
        "iroh_bridge_mailbox_or_offline_queue" -> stringResource(R.string.bridge_runtime_visibility_iroh_bridge_mailbox_or_offline_queue)
        else -> stringResource(R.string.bridge_runtime_unknown)
    }
    val relayOnlyScopeText = when (status?.relayOnlyScope) {
        "queue_only" -> stringResource(R.string.bridge_relay_only_scope_queue_only)
        "bridge_or_mailbox_only" -> stringResource(R.string.bridge_relay_only_scope_bridge_or_mailbox_only)
        "disabled" -> stringResource(R.string.bridge_relay_only_scope_disabled)
        else -> stringResource(R.string.bridge_runtime_unknown)
    }
    val lastOutcomeText = when (status?.lastOutcome?.route) {
        "iroh_live" -> stringResource(R.string.bridge_last_outcome_iroh_live)
        "bridge_websocket_tls" -> stringResource(R.string.bridge_last_outcome_bridge_websocket_tls)
        "bridge_domain_front" -> stringResource(R.string.bridge_last_outcome_bridge_domain_front)
        "bridge_meek" -> stringResource(R.string.bridge_last_outcome_bridge_meek)
        "bridge_obfs4" -> stringResource(R.string.bridge_last_outcome_bridge_obfs4)
        "local_mesh" -> stringResource(R.string.bridge_last_outcome_local_mesh)
        "mailbox_bridge" -> stringResource(R.string.bridge_last_outcome_mailbox_bridge)
        "offline_queue" -> stringResource(R.string.bridge_last_outcome_offline_queue)
        "relay_only_deferred" -> stringResource(R.string.bridge_last_outcome_relay_only_deferred)
        "failed" -> stringResource(R.string.bridge_last_outcome_failed)
        else -> stringResource(R.string.bridge_last_outcome_none)
    }
    val listenerRouteText = when (status?.bridgeListenerRoute) {
        "bridge_websocket_tls" -> stringResource(R.string.bridge_last_outcome_bridge_websocket_tls)
        "bridge_domain_front" -> stringResource(R.string.bridge_last_outcome_bridge_domain_front)
        "bridge_meek" -> stringResource(R.string.bridge_last_outcome_bridge_meek)
        "bridge_obfs4" -> stringResource(R.string.bridge_last_outcome_bridge_obfs4)
        "mailbox_bridge" -> stringResource(R.string.bridge_last_outcome_mailbox_bridge)
        else -> stringResource(R.string.bridge_runtime_unknown)
    }
    val listenerText = if (status?.bridgeListenerConnected == true) {
        stringResource(R.string.bridge_listener_connected, listenerRouteText)
    } else {
        stringResource(R.string.bridge_listener_disconnected)
    }
    val callCapabilityText = if (status?.capabilities?.realtimeCalls == true) {
        stringResource(R.string.bridge_capability_calls_available)
    } else {
        stringResource(R.string.bridge_capability_calls_unavailable)
    }
    val attachmentCapabilityText = if (status?.capabilities?.largeAttachments == true) {
        stringResource(R.string.bridge_capability_attachments_available)
    } else {
        stringResource(
            R.string.bridge_capability_attachments_limited,
            status?.capabilities?.maxAttachmentBytes?.toString() ?: "0"
        )
    }
    val manifestText = status?.manifest?.let {
        stringResource(
            R.string.bridge_manifest_summary,
            it.version.toString(),
            it.bridgeCount.toString(),
            it.source ?: stringResource(R.string.bridge_runtime_unknown),
        )
    } ?: stringResource(R.string.bridge_manifest_absent)

    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Text(
                stringResource(R.string.bridge_runtime_title),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
            )
            Text(
                stringResource(R.string.bridge_runtime_profile_label, profileLabel(status?.connectionProfile)),
                style = MaterialTheme.typography.bodyMedium,
            )
            Text(
                stringResource(R.string.bridge_runtime_stack_label, stackText),
                style = MaterialTheme.typography.bodyMedium,
            )
            Text(
                stringResource(R.string.bridge_runtime_visibility_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(routeVisibilityText, style = MaterialTheme.typography.bodySmall)
            Text(
                stringResource(R.string.bridge_relay_only_scope_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(relayOnlyScopeText, style = MaterialTheme.typography.bodySmall)
            Text(
                stringResource(R.string.bridge_last_outcome_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(lastOutcomeText, style = MaterialTheme.typography.bodySmall)
            Text(
                stringResource(R.string.bridge_listener_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(listenerText, style = MaterialTheme.typography.bodySmall)
            Text(
                stringResource(R.string.bridge_mailbox_depth_label, status?.bridgeMailboxDepth ?: 0),
                style = MaterialTheme.typography.bodySmall,
            )
            Text(
                stringResource(R.string.bridge_capability_calls_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(callCapabilityText, style = MaterialTheme.typography.bodySmall)
            Text(
                stringResource(R.string.bridge_capability_attachments_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(attachmentCapabilityText, style = MaterialTheme.typography.bodySmall)
            Text(
                stringResource(R.string.bridge_manifest_label),
                style = MaterialTheme.typography.labelMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Text(manifestText, style = MaterialTheme.typography.bodySmall)
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Censorship level card
// ─────────────────────────────────────────────────────────────────────────────

@Composable
private fun CensorshipCard(level: String, onRecheck: () -> Unit) {
    val isDark = isSystemInDarkTheme()
    val (color, descRes) = when (level) {
        "None"     -> (if (isDark) Color(0xFF81C784) else Color(0xFF2E7D32)) to R.string.bridge_level_none
        "Light"    -> (if (isDark) Color(0xFFFFF59D) else Color(0xFFF57F17)) to R.string.bridge_level_light
        "Moderate" -> (if (isDark) Color(0xFFFFCC80) else Color(0xFFE65100)) to R.string.bridge_level_moderate
        "Heavy"    -> (if (isDark) Color(0xFFEF9A9A) else Color(0xFFC62828)) to R.string.bridge_level_heavy
        "Extreme"  -> (if (isDark) Color(0xFFCE93D8) else Color(0xFF6A1B9A)) to R.string.bridge_level_extreme
        else       -> MaterialTheme.colorScheme.outline to R.string.bridge_level_unknown
    }

    Card(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.padding(16.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Icon(Icons.Default.Security, contentDescription = null, tint = color, modifier = Modifier.size(32.dp))
            Column(modifier = Modifier.weight(1f)) {
                Text(stringResource(R.string.bridge_censorship_level, level), fontWeight = FontWeight.Bold)
                Text(stringResource(descRes), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            TextButton(onClick = onRecheck) { Text(stringResource(R.string.bridge_recheck)) }
        }
    }
}

@Composable
private fun RelayOnlyCard(enabled: Boolean, locked: Boolean, onToggle: (Boolean) -> Unit) {
    var localEnabled by remember(enabled) { mutableStateOf(enabled) }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Icon(
                    Icons.Default.Security,
                    contentDescription = null,
                    tint = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.size(28.dp)
                )
                Column(modifier = Modifier.weight(1f)) {
                    Text(
                        stringResource(R.string.bridge_relay_only_title),
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        stringResource(R.string.bridge_relay_only_desc),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Switch(
                    checked = if (locked) true else localEnabled,
                    onCheckedChange = { v ->
                        if (!locked) {
                            localEnabled = v
                            onToggle(v)
                        }
                    },
                    enabled = !locked,
                )
            }
            if (locked) {
                Text(
                    stringResource(R.string.bridge_relay_only_profile_forced),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
        }
    }
}

@Composable
private fun CustomDerpRelaysCard(
    config: com.ada.messenger.core.RelayNodesConfig,
    onAddRelay: (String) -> Unit,
    onRemoveRelay: (String) -> Unit,
    onToggleDefaultN0: (Boolean) -> Unit,
) {
    var draftUrl by remember { mutableStateOf("") }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("Собственные и комьюнити DERP-реле", fontWeight = FontWeight.Bold)
            Text(
                "Позволяют работать независимо от инфраструктуры n0.computer и автора. Принимаются только HTTPS-домены.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Использовать стандартные реле n0", style = MaterialTheme.typography.bodyMedium)
                    Text(
                        if (config.customRelays.isEmpty()) "Добавьте своё реле, чтобы отключить n0"
                        else "Отключите для полной автономности на своих реле",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                Switch(
                    checked = config.useDefaultN0,
                    enabled = config.customRelays.isNotEmpty() || !config.useDefaultN0,
                    onCheckedChange = onToggleDefaultN0,
                )
            }
            config.customRelays.forEach { url ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(url, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                    IconButton(onClick = { onRemoveRelay(url) }) {
                        Icon(Icons.Default.Delete, contentDescription = "Удалить реле")
                    }
                }
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                OutlinedTextField(
                    value = draftUrl,
                    onValueChange = { draftUrl = it },
                    label = { Text("https://derp.example.org") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                OutlinedButton(
                    onClick = {
                        val trimmed = draftUrl.trim()
                        if (trimmed.isNotBlank()) {
                            onAddRelay(trimmed)
                            draftUrl = ""
                        }
                    },
                ) {
                    Text("Добавить")
                }
            }
        }
    }
}

@Composable
private fun WebRtcTurnSettingsCard(
    settings: com.ada.messenger.core.WebRtcTurnSettings,
    onSave: (com.ada.messenger.core.WebRtcTurnSettings) -> Unit,
) {
    var allowPublic by remember(settings.allowPublicTurnFallback) { mutableStateOf(settings.allowPublicTurnFallback) }
    var customUrl by remember(settings.customTurnUrl) { mutableStateOf(settings.customTurnUrl) }
    var customUser by remember(settings.customTurnUsername) { mutableStateOf(settings.customTurnUsername) }
    var customPass by remember(settings.customTurnCredential) { mutableStateOf(settings.customTurnCredential) }

    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("WebRTC TURN (звонки при сложном NAT)", fontWeight = FontWeight.Bold)
            Text(
                "По умолчанию звонки идут через локальный Iroh Relay Proxy (iceServers = []). Сторонний TURN раскрывает ваш IP оператору TURN-сервера.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(modifier = Modifier.weight(1f)) {
                    Text("Публичный TURN (для безопасных стран)", style = MaterialTheme.typography.bodyMedium)
                    Text(
                        "⚠️ Раскрывает ваш IP серверам freestun.net / metered.ca",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                    )
                }
                Switch(
                    checked = allowPublic,
                    onCheckedChange = {
                        allowPublic = it
                        onSave(
                            com.ada.messenger.core.WebRtcTurnSettings(
                                allowPublicTurnFallback = it,
                                customTurnUrl = customUrl,
                                customTurnUsername = customUser,
                                customTurnCredential = customPass,
                            )
                        )
                    },
                )
            }
            OutlinedTextField(
                value = customUrl,
                onValueChange = { customUrl = it },
                label = { Text("Свой TURN URL (turns:turn.example.org:5349)") },
                singleLine = true,
                modifier = Modifier.fillMaxWidth(),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                OutlinedTextField(
                    value = customUser,
                    onValueChange = { customUser = it },
                    label = { Text("Логин") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                OutlinedTextField(
                    value = customPass,
                    onValueChange = { customPass = it },
                    label = { Text("Пароль") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
            }
            OutlinedButton(
                onClick = {
                    onSave(
                        com.ada.messenger.core.WebRtcTurnSettings(
                            allowPublicTurnFallback = allowPublic,
                            customTurnUrl = customUrl.trim(),
                            customTurnUsername = customUser.trim(),
                            customTurnCredential = customPass.trim(),
                        )
                    )
                },
                modifier = Modifier.align(Alignment.End),
            ) {
                Text("Сохранить TURN")
            }
        }
    }
}

@Composable
private fun TrustedManifestPublishersCard(
    publishers: List<com.ada.messenger.core.TrustedManifestPublisher>,
    onAddPublisher: (String) -> Unit,
    onRevokePublisher: (String) -> Unit,
) {
    var draftKey by remember { mutableStateOf("") }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text("Доверенные издатели манифестов", fontWeight = FontWeight.Bold)
            Text(
                "Нет неотключаемых ключей автора: вы можете добавить ключи комьюнити (в т.ч. M-of-N кворум) и отозвать любого издателя в один клик.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            if (publishers.isEmpty()) {
                Text(
                    "Нет доверенных издателей. Добавьте Ed25519-ключ ниже.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            } else {
                publishers.forEach { pub ->
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = pub.fingerprint + if (pub.builtin) " (встроенный)" else " (пользовательский)",
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = FontWeight.Medium,
                            )
                            Text(
                                text = "Активных мостов: ${pub.bridgeCount}",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                        TextButton(onClick = { onRevokePublisher(pub.publicKeyHex) }) {
                            Text("Отозвать", color = MaterialTheme.colorScheme.error)
                        }
                    }
                }
            }
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                OutlinedTextField(
                    value = draftKey,
                    onValueChange = { draftKey = it },
                    label = { Text("Ed25519 ключ издателя (64 hex)") },
                    singleLine = true,
                    modifier = Modifier.weight(1f),
                )
                OutlinedButton(
                    onClick = {
                        val trimmed = draftKey.trim()
                        if (trimmed.isNotBlank()) {
                            onAddPublisher(trimmed)
                            draftKey = ""
                        }
                    },
                ) {
                    Text("Добавить")
                }
            }
        }
    }
}

@Composable
private fun profileLabel(profile: String?): String {
    val resId = when (profile) {
        "normal" -> R.string.bridge_profile_normal
        "mobile_saver" -> R.string.bridge_profile_mobile_saver
        "censored_light" -> R.string.bridge_profile_censored_light
        "censored_heavy" -> R.string.bridge_profile_censored_heavy
        "allowlist_only" -> R.string.bridge_profile_allowlist_only
        "incident_safe" -> R.string.bridge_profile_incident_safe
        else -> R.string.bridge_profile_auto
    }
    return stringResource(resId)
}

@Composable
private fun ConnectionProfileSelector(
    currentProfile: String,
    onProfileSelected: (String) -> Unit,
) {
    var localSelectedProfile by remember(currentProfile) { mutableStateOf(currentProfile) }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
                stringResource(R.string.bridge_profile_title),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Bold,
            )
            Spacer(Modifier.height(4.dp))
            CONNECTION_PROFILES.forEach { profile ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            localSelectedProfile = profile.key
                            onProfileSelected(profile.key)
                        }
                        .padding(vertical = 4.dp)
                ) {
                    RadioButton(
                        selected = localSelectedProfile == profile.key,
                        onClick = null,
                    )
                    Column(modifier = Modifier.weight(1f).padding(start = 4.dp)) {
                        Text(
                            stringResource(profile.labelRes),
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(
                            stringResource(profile.descRes),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Mode selector
// ─────────────────────────────────────────────────────────────────────────────

@Composable
private fun ModeSelector(currentMode: String, onModeSelected: (String) -> Unit) {
    var localSelectedMode by remember(currentMode) { mutableStateOf(currentMode) }
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(stringResource(R.string.bridge_mode_title), style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold)
            Spacer(Modifier.height(4.dp))
            MODES.forEach { mode ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier
                        .fillMaxWidth()
                        .clickable {
                            localSelectedMode = mode.key
                            onModeSelected(mode.key)
                        }
                        .padding(vertical = 4.dp)
                ) {
                    RadioButton(
                        selected = localSelectedMode == mode.key,
                        onClick = null
                    )
                    Column(modifier = Modifier.weight(1f).padding(start = 4.dp)) {
                        Text(
                            stringResource(mode.labelRes),
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        Text(
                            stringResource(mode.descRes),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Single bridge row
// ─────────────────────────────────────────────────────────────────────────────

@Composable
private fun BridgeRow(address: String, protocol: String, reachable: Boolean) {
    val isDark = isSystemInDarkTheme()
    val reachableColor = if (isDark) Color(0xFF81C784) else Color(0xFF2E7D32)
    val unreachableColor = if (isDark) Color(0xFFEF9A9A) else Color(0xFFC62828)
    Card(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.padding(12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Icon(
                imageVector = if (reachable) Icons.Default.CheckCircle else Icons.Default.ErrorOutline,
                contentDescription = null,
                tint = if (reachable) reachableColor else unreachableColor,
                modifier = Modifier.size(20.dp)
            )
            Column(modifier = Modifier.weight(1f)) {
                Text(address, style = MaterialTheme.typography.bodyMedium)
                if (protocol.isNotBlank()) {
                    Text(protocol, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
            Text(
                stringResource(if (reachable) R.string.bridge_status_online else R.string.bridge_status_offline),
                style = MaterialTheme.typography.labelSmall,
                color = if (reachable) reachableColor else unreachableColor
            )
        }
    }
}
