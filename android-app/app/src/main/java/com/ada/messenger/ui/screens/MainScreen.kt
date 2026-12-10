package com.ada.messenger.ui.screens

import android.content.Intent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Chat
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Call
import androidx.compose.material.icons.filled.ChatBubble
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.VerifiedUser
import androidx.compose.material.icons.outlined.Call
import androidx.compose.material.icons.outlined.ChatBubbleOutline
import androidx.compose.material.icons.outlined.Forum
import androidx.compose.material.icons.outlined.GroupAdd
import androidx.compose.material.icons.outlined.QrCode2
import androidx.compose.material.icons.outlined.QrCodeScanner
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Shield
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import com.ada.messenger.R
import com.ada.messenger.core.AdaCoreViewModel
import com.ada.messenger.core.AdaCoreViewModel.ConnectionLevel
import com.ada.messenger.core.ConversationItem
import com.ada.messenger.ui.components.ConnectionStatusBar
import com.ada.messenger.ui.components.GroupAvatar
import com.ada.messenger.ui.components.OwnAvatar
import com.ada.messenger.ui.components.PeerAvatar
import com.ada.messenger.ui.components.QrCodeImage
import com.ada.messenger.ui.theme.AdaBrandingStyle
import com.ada.messenger.ui.theme.adaColors
import kotlinx.coroutines.delay
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

private enum class MainTab { CHATS, CALLS }

@OptIn(ExperimentalMaterial3Api::class, ExperimentalFoundationApi::class)
@Composable
fun MainScreen(
    viewModel: AdaCoreViewModel,
    onChatSelected: (convId: String, displayName: String) -> Unit,
    onOpenBridge: () -> Unit = {},
    onOpenQrScanner: () -> Unit = {},
    @Suppress("UNUSED_PARAMETER") onOpenCall: () -> Unit = {},
    onOpenSettings: () -> Unit = {},
) {
    val conversations by viewModel.conversations.collectAsState()
    val searchResults by viewModel.searchResults.collectAsState()
    val isCleanMode by viewModel.isCleanMode.collectAsState()
    val onlinePeers by viewModel.onlinePeers.collectAsState()
    val verifiedContacts by viewModel.verifiedContacts.collectAsState()
    val connectionLevel by viewModel.connectionLevel.collectAsState()
    val lastTransportOutcome by viewModel.lastTransportOutcome.collectAsState()
    var showAddDialog by remember { mutableStateOf(false) }
    var showMyQrDialog by remember { mutableStateOf(false) }
    var showCreateGroupDialog by remember { mutableStateOf(false) }
    var convToDelete by remember { mutableStateOf<ConversationItem?>(null) }

    var searchQuery by remember { mutableStateOf("") }
    var searchActive by remember { mutableStateOf(false) }
    val filteredConversations = remember(conversations, searchResults, searchQuery) {
        if (searchQuery.isBlank()) conversations else searchResults
    }

    var fabExpanded by remember { mutableStateOf(false) }
    val haptic = LocalHapticFeedback.current
    val ada = MaterialTheme.adaColors

    var isLoading by remember { mutableStateOf(conversations.isEmpty()) }
    LaunchedEffect(Unit) {
        if (conversations.isEmpty()) {
            val deadline = System.currentTimeMillis() + 4_000L
            while (conversations.isEmpty() && System.currentTimeMillis() < deadline) {
                delay(100L)
            }
            isLoading = false
        }
    }

    LaunchedEffect(Unit) { viewModel.refreshConversations() }

    LaunchedEffect(searchQuery) {
        viewModel.searchConversations(searchQuery)
    }

    var selectedTab by remember { mutableStateOf(MainTab.CHATS) }
    val callHistory by viewModel.callHistory.collectAsState()

    LaunchedEffect(selectedTab) {
        when (selectedTab) {
            MainTab.CHATS -> while (true) {
                delay(3000L)
                viewModel.refreshConversations()
            }
            MainTab.CALLS -> viewModel.refreshCallHistory()
        }
    }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        topBar = {
            Column {
                TopAppBar(
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = MaterialTheme.colorScheme.background,
                        scrolledContainerColor = MaterialTheme.colorScheme.surface,
                        titleContentColor = MaterialTheme.colorScheme.onBackground,
                        actionIconContentColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    ),
                    title = {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(9.dp),
                        ) {
                            Icon(
                                painter = painterResource(id = R.drawable.ic_ada_logo),
                                contentDescription = null,
                                modifier = Modifier.size(21.dp),
                                tint = MaterialTheme.colorScheme.primary,
                            )
                            Text(
                                text = "ADA",
                                style = AdaBrandingStyle,
                                color = MaterialTheme.colorScheme.onBackground,
                            )
                            val dotColor = when (connectionLevel) {
                                ConnectionLevel.GREEN -> ada.onlineDot
                                ConnectionLevel.YELLOW, ConnectionLevel.ORANGE -> ada.statusWarnDot
                                ConnectionLevel.RED -> ada.statusErrorDot
                            }
                            Box(
                                modifier = Modifier
                                    .size(7.dp)
                                    .clip(CircleShape)
                                    .background(dotColor),
                            )
                        }
                    },
                    actions = {
                        IconButton(onClick = {
                            searchActive = !searchActive
                            if (!searchActive) searchQuery = ""
                        }) {
                            Icon(
                                imageVector = if (searchActive) Icons.Default.Close else Icons.Outlined.Search,
                                contentDescription = stringResource(R.string.cd_search),
                            )
                        }
                        IconButton(onClick = { showMyQrDialog = true }) {
                            Icon(
                                imageVector = Icons.Outlined.QrCode2,
                                contentDescription = stringResource(R.string.cd_my_qr),
                            )
                        }
                        IconButton(onClick = onOpenBridge) {
                            Icon(
                                imageVector = Icons.Outlined.Shield,
                                contentDescription = "Bridge settings",
                            )
                        }
                    },
                )
                HorizontalDivider(thickness = 1.dp, color = ada.hairline)
            }
        },
        bottomBar = {
            Column {
                HorizontalDivider(thickness = 1.dp, color = ada.hairline)
                val bottomNavItemColors = NavigationBarItemDefaults.colors(
                    selectedIconColor = MaterialTheme.colorScheme.primary,
                    selectedTextColor = MaterialTheme.colorScheme.onBackground,
                    indicatorColor = MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.72f),
                    unselectedIconColor = MaterialTheme.colorScheme.onSurfaceVariant,
                    unselectedTextColor = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                NavigationBar(
                    containerColor = ada.navSurface,
                    tonalElevation = 0.dp,
                ) {
                    NavigationBarItem(
                        selected = selectedTab == MainTab.CHATS,
                        onClick = { selectedTab = MainTab.CHATS },
                        icon = {
                            Icon(
                                imageVector = if (selectedTab == MainTab.CHATS) Icons.Filled.ChatBubble else Icons.Outlined.ChatBubbleOutline,
                                contentDescription = null,
                            )
                        },
                        label = {
                            Text(
                                text = stringResource(R.string.nav_chats),
                                style = MaterialTheme.typography.labelSmall,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        },
                        alwaysShowLabel = true,
                        colors = bottomNavItemColors,
                    )
                    NavigationBarItem(
                        selected = selectedTab == MainTab.CALLS,
                        onClick = {
                            selectedTab = MainTab.CALLS
                            viewModel.refreshCallHistory()
                        },
                        icon = {
                            Icon(
                                imageVector = if (selectedTab == MainTab.CALLS) Icons.Filled.Call else Icons.Outlined.Call,
                                contentDescription = null,
                            )
                        },
                        label = {
                            Text(
                                text = stringResource(R.string.nav_calls),
                                style = MaterialTheme.typography.labelSmall,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        },
                        alwaysShowLabel = true,
                        colors = bottomNavItemColors,
                    )
                    NavigationBarItem(
                        selected = false,
                        onClick = onOpenSettings,
                        icon = {
                            Icon(
                                imageVector = Icons.Outlined.Settings,
                                contentDescription = null,
                            )
                        },
                        label = {
                            Text(
                                text = stringResource(R.string.settings_title),
                                style = MaterialTheme.typography.labelSmall,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        },
                        alwaysShowLabel = true,
                        colors = bottomNavItemColors,
                    )
                }
            }
        },
        floatingActionButton = {
            if (selectedTab == MainTab.CHATS) {
                Column(horizontalAlignment = Alignment.End) {
                    AnimatedVisibility(
                        visible = fabExpanded,
                        enter = slideInVertically(initialOffsetY = { it / 2 }) + fadeIn(tween(180)),
                        exit = slideOutVertically(targetOffsetY = { it / 2 }) + fadeOut(tween(150)),
                    ) {
                        Column(
                            horizontalAlignment = Alignment.End,
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                            modifier = Modifier.padding(bottom = 12.dp),
                        ) {
                            FabMenuAction(
                                icon = Icons.Outlined.QrCodeScanner,
                                label = stringResource(R.string.cd_scan_qr),
                                onClick = {
                                    fabExpanded = false
                                    onOpenQrScanner()
                                },
                            )
                            FabMenuAction(
                                icon = Icons.Outlined.GroupAdd,
                                label = stringResource(R.string.cd_new_group),
                                onClick = {
                                    fabExpanded = false
                                    showCreateGroupDialog = true
                                },
                            )
                            FabMenuAction(
                                icon = Icons.AutoMirrored.Outlined.Chat,
                                label = stringResource(R.string.cd_new_chat),
                                onClick = {
                                    fabExpanded = false
                                    showAddDialog = true
                                },
                            )
                        }
                    }
                    FloatingActionButton(
                        onClick = {
                            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                            fabExpanded = !fabExpanded
                        },
                        shape = RoundedCornerShape(16.dp),
                        containerColor = MaterialTheme.colorScheme.primary,
                        contentColor = MaterialTheme.colorScheme.onPrimary,
                        elevation = FloatingActionButtonDefaults.elevation(
                            defaultElevation = 2.dp,
                            pressedElevation = 4.dp,
                        ),
                    ) {
                        Icon(
                            imageVector = if (fabExpanded) Icons.Default.Close else Icons.Default.Add,
                            contentDescription = stringResource(R.string.cd_new_chat),
                        )
                    }
                }
            }
        },
    ) { padding ->
        Column(modifier = Modifier.padding(padding).fillMaxSize()) {
            ConnectionStatusBar(
                level = connectionLevel,
                lastOutcome = lastTransportOutcome,
            )

            if (selectedTab == MainTab.CALLS) {
                CallsTabContent(history = callHistory, modifier = Modifier.fillMaxSize())
            } else {
                AnimatedVisibility(visible = searchActive) {
                    OutlinedTextField(
                        value = searchQuery,
                        onValueChange = { searchQuery = it },
                        placeholder = {
                            Text(
                                text = stringResource(R.string.search_chats_hint),
                                style = MaterialTheme.typography.bodyMedium,
                            )
                        },
                        singleLine = true,
                        leadingIcon = {
                            Icon(
                                imageVector = Icons.Outlined.Search,
                                contentDescription = null,
                                modifier = Modifier.size(20.dp),
                            )
                        },
                        trailingIcon = {
                            if (searchQuery.isNotEmpty()) {
                                IconButton(onClick = { searchQuery = "" }) {
                                    Icon(
                                        imageVector = Icons.Default.Close,
                                        contentDescription = stringResource(R.string.button_clear),
                                        modifier = Modifier.size(18.dp),
                                    )
                                }
                            }
                        },
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 10.dp),
                        shape = RoundedCornerShape(14.dp),
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedContainerColor = ada.cardSurface,
                            unfocusedContainerColor = ada.cardSurface,
                            focusedBorderColor = MaterialTheme.colorScheme.primary,
                            unfocusedBorderColor = ada.hairline,
                        ),
                    )
                }

                if (isLoading && filteredConversations.isEmpty() && searchQuery.isBlank()) {
                    ShimmerConversationList()
                } else if (filteredConversations.isEmpty() && searchQuery.isBlank()) {
                    Box(
                        modifier = Modifier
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
                                        imageVector = Icons.Outlined.Forum,
                                        contentDescription = null,
                                        tint = MaterialTheme.colorScheme.primary,
                                        modifier = Modifier.size(28.dp),
                                    )
                                }
                            }
                            Spacer(Modifier.height(4.dp))
                            Text(
                                text = stringResource(R.string.main_no_chats),
                                style = MaterialTheme.typography.titleMedium,
                                color = MaterialTheme.colorScheme.onBackground,
                                textAlign = TextAlign.Center,
                            )
                            Text(
                                text = stringResource(R.string.main_no_chats_hint),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                textAlign = TextAlign.Center,
                            )
                            Spacer(Modifier.height(6.dp))
                            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                Button(
                                    onClick = { showAddDialog = true },
                                    shape = RoundedCornerShape(12.dp),
                                    contentPadding = PaddingValues(horizontal = 18.dp, vertical = 10.dp),
                                ) {
                                    Icon(
                                        imageVector = Icons.AutoMirrored.Outlined.Chat,
                                        contentDescription = null,
                                        modifier = Modifier.size(18.dp),
                                    )
                                    Spacer(Modifier.width(8.dp))
                                    Text(stringResource(R.string.cd_new_chat))
                                }
                                OutlinedButton(
                                    onClick = onOpenQrScanner,
                                    shape = RoundedCornerShape(12.dp),
                                    border = BorderStroke(1.dp, ada.hairline),
                                    contentPadding = PaddingValues(horizontal = 16.dp, vertical = 10.dp),
                                ) {
                                    Icon(
                                        imageVector = Icons.Outlined.QrCodeScanner,
                                        contentDescription = null,
                                        modifier = Modifier.size(18.dp),
                                    )
                                    Spacer(Modifier.width(6.dp))
                                    Text("QR")
                                }
                            }
                        }
                    }
                } else {
                    Box(modifier = Modifier.fillMaxSize()) {
                        LazyColumn(
                            contentPadding = PaddingValues(vertical = 4.dp),
                        ) {
                            items(filteredConversations, key = { it.id }) { conv ->
                                val dismissState = rememberSwipeToDismissBoxState(
                                    confirmValueChange = { value ->
                                        if (value != SwipeToDismissBoxValue.Settled) {
                                            convToDelete = conv
                                        }
                                        false
                                    },
                                )
                                SwipeToDismissBox(
                                    state = dismissState,
                                    modifier = Modifier.animateItemPlacement(tween(220)),
                                    backgroundContent = {
                                        Box(
                                            modifier = Modifier
                                                .fillMaxSize()
                                                .background(MaterialTheme.colorScheme.errorContainer)
                                                .padding(horizontal = 24.dp),
                                            contentAlignment = Alignment.CenterEnd,
                                        ) {
                                            Icon(
                                                imageVector = Icons.Filled.Delete,
                                                contentDescription = null,
                                                tint = MaterialTheme.colorScheme.onErrorContainer,
                                            )
                                        }
                                    },
                                    enableDismissFromStartToEnd = false,
                                ) {
                                    Column(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .background(MaterialTheme.colorScheme.background),
                                    ) {
                                        ConversationRow(
                                            conv = conv,
                                            isOnline = conv.peerIdB64?.let { peerId -> (peerId in onlinePeers).takeIf { it } },
                                            isVerified = conv.peerIdB64?.let { it in verifiedContacts } ?: false,
                                            onClick = {
                                                haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                                                onChatSelected(conv.id, conv.displayName.ifBlank { conv.id })
                                            },
                                            onLongClick = {
                                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                                convToDelete = conv
                                            },
                                        )
                                        HorizontalDivider(
                                            modifier = Modifier.padding(start = 78.dp, end = 16.dp),
                                            thickness = 0.5.dp,
                                            color = ada.hairline,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    val errorCleanMode = stringResource(R.string.error_clean_mode_no_contacts)
    val errorInvalidLink = stringResource(R.string.error_invalid_contact_link)

    if (showAddDialog) {
        NewChatDialog(
            onDismiss = { showAddDialog = false },
            onScanQr = { showAddDialog = false; onOpenQrScanner() },
            onCreateGroup = { showAddDialog = false; showCreateGroupDialog = true },
            onConfirm = { rawContact ->
                if (isCleanMode) {
                    errorCleanMode
                } else if (viewModel.importContactFromText(rawContact)) {
                    showAddDialog = false
                    null
                } else {
                    errorInvalidLink
                }
            },
        )
    }

    if (showCreateGroupDialog) {
        CreateGroupDialog(
            onDismiss = { showCreateGroupDialog = false },
            onCreate = { name ->
                showCreateGroupDialog = false
                viewModel.createGroup(name) { groupIdHex ->
                    if (groupIdHex != null) {
                        onChatSelected("g:$groupIdHex", name)
                    }
                }
            },
        )
    }

    if (showMyQrDialog) {
        val contactJson = remember { viewModel.getContactCardJson() }
        val contactLink = remember(contactJson) { viewModel.generateContactLink() }
        val avatarIndex by viewModel.myAvatarIndex.collectAsState()
        MyQrDialog(
            contactJson = contactJson,
            contactLink = contactLink,
            displayName = viewModel.myDisplayName.collectAsState().value ?: "",
            avatarIndex = avatarIndex,
            onDismiss = { showMyQrDialog = false },
        )
    }

    convToDelete?.let { conv ->
        AlertDialog(
            onDismissRequest = { convToDelete = null },
            title = { Text(stringResource(R.string.dialog_delete_chat_title)) },
            text = {
                Text(stringResource(R.string.dialog_delete_chat_text, conv.displayName.ifBlank { conv.id.take(12) + "…" }))
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        viewModel.deleteConversation(conv.id)
                        convToDelete = null
                    },
                ) { Text(stringResource(R.string.action_delete), color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = {
                TextButton(onClick = { convToDelete = null }) { Text(stringResource(R.string.button_cancel)) }
            },
        )
    }
}

@Composable
private fun FabMenuAction(
    icon: ImageVector,
    label: String,
    onClick: () -> Unit,
) {
    val ada = MaterialTheme.adaColors
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(14.dp),
        color = ada.cardSurface,
        border = BorderStroke(1.dp, ada.hairline),
        shadowElevation = 2.dp,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Icon(
                imageVector = icon,
                contentDescription = null,
                tint = MaterialTheme.colorScheme.primary,
                modifier = Modifier.size(19.dp),
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelLarge,
                color = MaterialTheme.colorScheme.onSurface,
            )
        }
    }
}

// ── My QR dialog ───────────────────────────────────────────────────────────────

@Composable
private fun MyQrDialog(
    contactJson: String?,
    displayName: String,
    avatarIndex: Int,
    contactLink: String?,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.dialog_my_contact_title)) },
        text = {
            Column(
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
                modifier = Modifier.fillMaxWidth(),
            ) {
                OwnAvatar(index = avatarIndex, size = 60.dp)
                if (contactJson != null) {
                    Surface(
                        shape = RoundedCornerShape(16.dp),
                        color = Color.White,
                        border = BorderStroke(1.dp, MaterialTheme.adaColors.hairline),
                    ) {
                        Box(modifier = Modifier.padding(12.dp)) {
                            QrCodeImage(
                                content = contactJson,
                                size = 216.dp,
                            )
                        }
                    }
                    Text(
                        text = displayName,
                        style = MaterialTheme.typography.titleSmall,
                        color = MaterialTheme.colorScheme.onSurface,
                    )
                    Text(
                        text = stringResource(R.string.dialog_my_contact_desc),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        textAlign = TextAlign.Center,
                    )
                    if (contactLink != null) {
                        val shareTitle = stringResource(R.string.dialog_share_contact_chooser)
                        OutlinedButton(
                            onClick = {
                                val intent = Intent(Intent.ACTION_SEND).apply {
                                    type = "text/plain"
                                    putExtra(Intent.EXTRA_TEXT, contactLink)
                                }
                                context.startActivity(Intent.createChooser(intent, shareTitle))
                            },
                            shape = RoundedCornerShape(12.dp),
                            modifier = Modifier.fillMaxWidth(),
                        ) {
                            Icon(Icons.Outlined.Share, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(Modifier.width(8.dp))
                            Text(stringResource(R.string.dialog_share_contact_link))
                        }
                    }
                } else {
                    Text(stringResource(R.string.dialog_profile_not_loaded))
                }
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.button_close)) }
        },
    )
}

// ── ConversationRow ────────────────────────────────────────────────────────────

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ConversationRow(
    conv: ConversationItem,
    isOnline: Boolean? = null,
    isVerified: Boolean = false,
    onClick: () -> Unit,
    onLongClick: () -> Unit,
) {
    val ada = MaterialTheme.adaColors
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .combinedClickable(onClick = onClick, onLongClick = onLongClick)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (conv.isGroup) {
            GroupAvatar(size = 50.dp)
        } else {
            PeerAvatar(
                peerId = conv.peerIdB64 ?: conv.id,
                displayName = conv.displayName,
                size = 50.dp,
                isOnline = isOnline,
            )
        }

        Column(
            modifier = Modifier.weight(1f),
            verticalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    modifier = Modifier.weight(1f, fill = false),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                ) {
                    Text(
                        text = conv.displayName.ifBlank { conv.id.take(12) + "…" },
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = if (conv.unreadCount > 0) FontWeight.Bold else FontWeight.SemiBold,
                        color = MaterialTheme.colorScheme.onBackground,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f, fill = false),
                    )
                    if (isVerified) {
                        Icon(
                            imageVector = Icons.Filled.VerifiedUser,
                            contentDescription = "Verified",
                            tint = ada.verifiedBadge,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                }
                Text(
                    text = formatTime(conv.lastActivityMs),
                    style = MaterialTheme.typography.labelSmall,
                    color = if (conv.unreadCount > 0)
                        MaterialTheme.colorScheme.primary
                    else
                        MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.padding(start = 8.dp),
                )
            }

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                val displayText = conversationPreviewText(conv)
                Text(
                    text = displayText,
                    modifier = Modifier.weight(1f),
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (conv.unreadCount > 0)
                        MaterialTheme.colorScheme.onBackground.copy(alpha = 0.88f)
                    else
                        MaterialTheme.colorScheme.onSurfaceVariant,
                )

                if (conv.unreadCount > 0) {
                    Box(
                        contentAlignment = Alignment.Center,
                        modifier = Modifier
                            .padding(start = 10.dp)
                            .defaultMinSize(minWidth = 20.dp, minHeight = 20.dp)
                            .background(
                                color = MaterialTheme.colorScheme.primary,
                                shape = RoundedCornerShape(50),
                            )
                            .padding(horizontal = 6.dp, vertical = 2.dp),
                    ) {
                        Text(
                            text = if (conv.unreadCount > 99) "99+" else conv.unreadCount.toString(),
                            style = MaterialTheme.typography.labelSmall,
                            color = MaterialTheme.colorScheme.onPrimary,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                }
            }
        }
    }
}

// ── New Chat dialog with QR scan option ───────────────────────────────────────

@Composable
private fun NewChatDialog(
    onDismiss: () -> Unit,
    onScanQr: () -> Unit,
    onCreateGroup: () -> Unit,
    onConfirm: (String) -> String?,
) {
    var contactInput by remember { mutableStateOf("") }
    var validationError by remember { mutableStateOf<String?>(null) }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.dialog_new_chat_title)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedTextField(
                    value = contactInput,
                    onValueChange = {
                        contactInput = it
                        validationError = null
                    },
                    label = { Text(stringResource(R.string.dialog_new_chat_label)) },
                    minLines = 2,
                    maxLines = 4,
                    isError = validationError != null,
                    supportingText = {
                        Text(validationError ?: stringResource(R.string.dialog_new_chat_hint))
                    },
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedButton(
                    onClick = onScanQr,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(
                        imageVector = Icons.Outlined.QrCodeScanner,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.dialog_new_chat_scan_qr))
                }
                OutlinedButton(
                    onClick = onCreateGroup,
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Icon(
                        imageVector = Icons.Outlined.GroupAdd,
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                    Text(stringResource(R.string.dialog_new_chat_create_group))
                }
            }
        },
        confirmButton = {
            TextButton(
                onClick = { validationError = onConfirm(contactInput) },
                enabled = contactInput.isNotBlank(),
            ) {
                Text(stringResource(R.string.dialog_new_chat_start))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text(stringResource(R.string.button_cancel)) }
        },
    )
}

@Composable
private fun CreateGroupDialog(
    onDismiss: () -> Unit,
    onCreate: (String) -> Unit,
) {
    var groupName by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Новая группа") },
        text = {
            OutlinedTextField(
                value = groupName,
                onValueChange = { groupName = it },
                label = { Text("Название группы") },
                singleLine = true,
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth(),
            )
        },
        confirmButton = {
            TextButton(
                onClick = { if (groupName.isNotBlank()) onCreate(groupName.trim()) },
                enabled = groupName.isNotBlank(),
            ) { Text("Создать") }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) { Text("Отмена") }
        },
    )
}

@Composable
private fun conversationPreviewText(conv: ConversationItem): String {
    val raw = conv.lastMessage.trim()
    val kind = conv.lastKind.lowercase(Locale.ROOT)
    val mime = conv.lastMimeType.lowercase(Locale.ROOT)
    val rawLower = raw.lowercase(Locale.ROOT)

    if (!conv.hasMessages) return stringResource(R.string.conversation_preview_no_messages)

    val isAudio = mime.startsWith("audio/") || rawLower == "voice" ||
        rawLower.startsWith("voice_") || rawLower.contains("voice_")
    val isImage = mime.startsWith("image/") || rawLower == "image" ||
        rawLower.endsWith(".jpg") || rawLower.endsWith(".jpeg") ||
        rawLower.endsWith(".png") || rawLower.endsWith(".webp")
    val isVideo = mime.startsWith("video/") || rawLower == "video" ||
        rawLower.endsWith(".mp4") || rawLower.endsWith(".mov") || rawLower.endsWith(".mkv")
    val isAttachment = kind == "file" || kind == "blob_ref" || raw.startsWith("📎") || raw.startsWith("рџ")

    return when {
        isAudio -> stringResource(R.string.message_type_voice)
        isImage -> stringResource(R.string.chat_action_photo)
        isVideo -> stringResource(R.string.message_type_video)
        kind == "audio_call" || rawLower == "audio_call" -> stringResource(R.string.chat_action_audio_call)
        kind == "video_call" || rawLower == "video_call" -> stringResource(R.string.chat_action_video_call)
        kind == "call" || rawLower == "call" -> stringResource(R.string.conversation_preview_call)
        kind == "group_call" && rawLower == "group_video_call" -> stringResource(R.string.conversation_preview_group_video_call)
        kind == "group_call" -> stringResource(R.string.conversation_preview_group_audio_call)
        kind == "group_invite" -> stringResource(R.string.conversation_preview_group_invite)
        isAttachment -> raw.removePrefix("📎").trim().takeIf {
            it.isNotBlank() && !it.startsWith("рџ") && it.lowercase(Locale.ROOT) != "file"
        } ?: stringResource(R.string.chat_action_file)
        raw.isNotBlank() && rawLower != "message" -> raw
        else -> stringResource(R.string.conversation_preview_message)
    }
}

private fun formatTime(ms: Long): String {
    if (ms == 0L) return ""
    val now = System.currentTimeMillis()
    val diff = now - ms
    return when {
        diff < 60_000L -> "сейчас"
        diff < 3_600_000L -> "${diff / 60_000L}м"
        diff < 86_400_000L -> SimpleDateFormat("HH:mm", Locale.getDefault()).format(Date(ms))
        else -> SimpleDateFormat("dd MMM", Locale.getDefault()).format(Date(ms))
    }
}

@Composable
private fun ShimmerConversationList() {
    val ada = MaterialTheme.adaColors
    val shimmerTransition = rememberInfiniteTransition(label = "shimmer")
    val shimmerAlpha by shimmerTransition.animateFloat(
        initialValue = 0.25f,
        targetValue = 0.55f,
        animationSpec = infiniteRepeatable(
            animation = tween(900),
            repeatMode = RepeatMode.Reverse,
        ),
        label = "shimmerAlpha",
    )
    LazyColumn(contentPadding = PaddingValues(vertical = 4.dp)) {
        items(6) {
            Column(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                ) {
                    Surface(
                        shape = CircleShape,
                        color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = shimmerAlpha),
                        modifier = Modifier.size(50.dp),
                    ) {}
                    Column(
                        modifier = Modifier.weight(1f),
                        verticalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Surface(
                            shape = RoundedCornerShape(6.dp),
                            color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = shimmerAlpha),
                            modifier = Modifier
                                .height(14.dp)
                                .fillMaxWidth(0.45f),
                        ) {}
                        Surface(
                            shape = RoundedCornerShape(6.dp),
                            color = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = shimmerAlpha * 0.7f),
                            modifier = Modifier
                                .height(11.dp)
                                .fillMaxWidth(0.75f),
                        ) {}
                    }
                }
                HorizontalDivider(
                    modifier = Modifier.padding(start = 78.dp, end = 16.dp),
                    thickness = 0.5.dp,
                    color = ada.hairline,
                )
            }
        }
    }
}
