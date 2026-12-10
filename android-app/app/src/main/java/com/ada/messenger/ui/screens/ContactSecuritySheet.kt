package com.ada.messenger.ui.screens

import android.widget.Toast
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.filled.ContentCopy
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Shield
import androidx.compose.material.icons.filled.VerifiedUser
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import java.security.MessageDigest
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalClipboardManager
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.R
import com.ada.messenger.core.ContactSecurityInfo
import com.ada.messenger.ui.components.QrCodeImage

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ContactSecuritySheet(
    securityInfo: ContactSecurityInfo,
    displayName: String,
    isVerified: Boolean,
    onToggleVerified: (Boolean) -> Unit,
    onSelectDirectP2pPolicy: (String) -> Unit = {},
    onAcceptKeyChange: (() -> Unit)? = null,
    onRejectKeyChange: (() -> Unit)? = null,
    onDismiss: () -> Unit,
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val context = LocalContext.current
    val clipboardManager = LocalClipboardManager.current

    var showQrScanner by remember { mutableStateOf(false) }
    var qrVerifyStatus by remember(securityInfo.safetyNumber, securityInfo.pending?.safetyNumber) { mutableStateOf<String?>(null) }

    val cleanDigits = remember(securityInfo.safetyNumber) {
        securityInfo.safetyNumber.filter { it.isDigit() }
    }
    val pendingDigits = remember(securityInfo.pending?.safetyNumber) {
        securityInfo.pending?.safetyNumber.orEmpty().filter { it.isDigit() }
    }
    val qrPayload = remember(cleanDigits) {
        if (cleanDigits.length == 60) "ada://safety/v2/$cleanDigits" else cleanDigits
    }
    val digitGroups = remember(cleanDigits) {
        cleanDigits.chunked(5)
    }
    val formattedSafetyString = remember(digitGroups) {
        digitGroups.chunked(3).joinToString("\n") { row -> row.joinToString("   ") }
    }

    if (showQrScanner) {
        Dialog(
            onDismissRequest = { showQrScanner = false },
            properties = DialogProperties(usePlatformDefaultWidth = false),
        ) {
            QrScannerScreen(
                titleText = "Сверка кода безопасности",
                promptText = "Наведите камеру на QR кода безопасности собеседника",
                onResult = { scannedRaw ->
                    showQrScanner = false
                    val trimmed = scannedRaw.trim()
                    val payload = when {
                        trimmed.startsWith("ada://safety/v2/", ignoreCase = true) ->
                            trimmed.substring("ada://safety/v2/".length)
                        trimmed.startsWith("ada://safety/", ignoreCase = true) ->
                            trimmed.substring("ada://safety/".length)
                        else -> trimmed
                    }
                    val normalized = payload.filter { it.isDigit() }
                    val scannedBytes = normalized.toByteArray(Charsets.US_ASCII)
                    val matchedActive = cleanDigits.length == 60 &&
                        normalized.length == 60 &&
                        MessageDigest.isEqual(scannedBytes, cleanDigits.toByteArray(Charsets.US_ASCII))
                    val matchedPending = pendingDigits.length == 60 &&
                        normalized.length == 60 &&
                        MessageDigest.isEqual(scannedBytes, pendingDigits.toByteArray(Charsets.US_ASCII))

                    qrVerifyStatus = when {
                        matchedActive && !securityInfo.keyChanged -> {
                            if (!isVerified) onToggleVerified(true)
                            "matched"
                        }
                        matchedActive && securityInfo.keyChanged -> "matched_old_while_pending"
                        matchedPending -> "matched_pending"
                        else -> "mismatch"
                    }
                },
                onClose = { showQrScanner = false },
            )
        }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        containerColor = MaterialTheme.colorScheme.surface,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 24.dp)
                .padding(bottom = 32.dp)
                .verticalScroll(rememberScrollState()),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            // Header icon
            Box(
                modifier = Modifier
                    .size(52.dp)
                    .clip(CircleShape)
                    .background(
                        if (isVerified) Color(0xFF1B5E20) else MaterialTheme.colorScheme.primaryContainer
                    ),
                contentAlignment = Alignment.Center,
            ) {
                Icon(
                    imageVector = if (isVerified) Icons.Filled.VerifiedUser else Icons.Filled.Shield,
                    contentDescription = null,
                    tint = if (isVerified) Color(0xFF81C784) else MaterialTheme.colorScheme.onPrimaryContainer,
                    modifier = Modifier.size(28.dp),
                )
            }

            Spacer(modifier = Modifier.height(12.dp))

            // Title
            Text(
                text = stringResource(R.string.security_sheet_title),
                style = MaterialTheme.typography.titleLarge,
                fontWeight = FontWeight.Bold,
                textAlign = TextAlign.Center,
            )

            Spacer(modifier = Modifier.height(6.dp))

            // Subtitle
            Text(
                text = stringResource(R.string.security_sheet_subtitle, displayName),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                textAlign = TextAlign.Center,
            )

            Spacer(modifier = Modifier.height(18.dp))

            // Security Badges (Card v4 & Post-Quantum)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterHorizontally),
            ) {
                // Card Auth Badge
                Surface(
                    shape = RoundedCornerShape(50),
                    color = if (securityInfo.ikAuthenticated)
                        MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.5f)
                    else
                        MaterialTheme.colorScheme.errorContainer.copy(alpha = 0.5f),
                    border = BorderStroke(
                        1.dp,
                        if (securityInfo.ikAuthenticated) MaterialTheme.colorScheme.primary.copy(alpha = 0.3f)
                        else MaterialTheme.colorScheme.error.copy(alpha = 0.3f)
                    ),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Icon(
                            imageVector = if (securityInfo.ikAuthenticated) Icons.Filled.CheckCircle else Icons.Filled.Warning,
                            contentDescription = null,
                            tint = if (securityInfo.ikAuthenticated) Color(0xFF66BB6A) else MaterialTheme.colorScheme.error,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(
                            text = stringResource(
                                if (securityInfo.ikAuthenticated) R.string.security_sheet_card_auth
                                else R.string.security_sheet_card_tofu
                            ),
                            style = MaterialTheme.typography.labelSmall,
                        )
                    }
                }

                // PQ Badge
                Surface(
                    shape = RoundedCornerShape(50),
                    color = if (securityInfo.isPostQuantum)
                        MaterialTheme.colorScheme.secondaryContainer.copy(alpha = 0.5f)
                    else
                        MaterialTheme.colorScheme.surfaceVariant,
                    border = BorderStroke(
                        1.dp,
                        if (securityInfo.isPostQuantum) MaterialTheme.colorScheme.secondary.copy(alpha = 0.3f)
                        else MaterialTheme.colorScheme.outlineVariant
                    ),
                ) {
                    Row(
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 5.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(4.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Filled.Shield,
                            contentDescription = null,
                            tint = if (securityInfo.isPostQuantum) MaterialTheme.colorScheme.secondary else MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(
                            text = stringResource(
                                if (securityInfo.isPostQuantum) R.string.security_sheet_pq_active
                                else R.string.security_sheet_pq_classic
                            ),
                            style = MaterialTheme.typography.labelSmall,
                        )
                    }
                }
            }

            // Stage 3: Explicit warning for legacy cards without ik_sig binding
            if (!securityInfo.ikAuthenticated) {
                Spacer(modifier = Modifier.height(12.dp))
                Surface(
                    shape = RoundedCornerShape(12.dp),
                    color = MaterialTheme.colorScheme.errorContainer.copy(alpha = 0.7f),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = "Устаревшая карточка контакта без криптографической подписи ik_sig. Обязательно сверьте 60-значный код безопасности лично или по альтернативному каналу.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.padding(12.dp),
                    )
                }
            }

            // Stage 3: Pending Key Change details inside sheet (shows new safety number!)
            if (securityInfo.keyChanged && securityInfo.pending != null) {
                Spacer(modifier = Modifier.height(12.dp))
                Surface(
                    shape = RoundedCornerShape(12.dp),
                    color = MaterialTheme.colorScheme.errorContainer,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Column(
                        modifier = Modifier.padding(12.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Text(
                            text = "Обнаружена смена ключа собеседника",
                            style = MaterialTheme.typography.titleSmall,
                            fontWeight = FontWeight.Bold,
                            color = MaterialTheme.colorScheme.onErrorContainer,
                        )
                        Text(
                            text = if (securityInfo.pending.ikAuthenticated) {
                                "Новый ключ подписан Ed25519-идентичностью контакта, но X3DH-ключ изменился. Сверьте новый код безопасности перед принятием."
                            } else {
                                "ВНИМАНИЕ: Новый ключ НЕ подписан (ik_authenticated=false)! Возможна атака MITM."
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onErrorContainer,
                        )
                        if (securityInfo.pending.safetyNumberFormatted.isNotBlank()) {
                            Text(
                                text = "Новый код:\n${securityInfo.pending.safetyNumberFormatted}",
                                fontFamily = FontFamily.Monospace,
                                style = MaterialTheme.typography.labelSmall,
                                color = MaterialTheme.colorScheme.onErrorContainer,
                            )
                        }
                        if (onAcceptKeyChange != null && onRejectKeyChange != null) {
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Button(
                                    onClick = onAcceptKeyChange,
                                    colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error),
                                    modifier = Modifier.weight(1f),
                                ) { Text("Принять новый ключ", maxLines = 1) }
                                TextButton(onClick = onRejectKeyChange) {
                                    Text("Отклонить", color = MaterialTheme.colorScheme.onErrorContainer)
                                }
                            }
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(16.dp))

            // QR Code for in-person verification (Stage 3: ada://safety/v2/<60digits>)
            Card(
                shape = RoundedCornerShape(16.dp),
                colors = CardDefaults.cardColors(containerColor = Color.White),
                elevation = CardDefaults.cardElevation(defaultElevation = 2.dp),
                modifier = Modifier.padding(8.dp),
            ) {
                Box(
                    modifier = Modifier.padding(14.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    QrCodeImage(
                        content = qrPayload,
                        size = 180.dp,
                    )
                }
            }

            qrVerifyStatus?.let { status ->
                val isPositive = status == "matched" || status == "matched_pending" || status == "matched_old_while_pending"
                val message = when (status) {
                    "matched" -> "✓ Код безопасности полностью совпал! Контакт помечен как проверенный."
                    "matched_pending" -> "✓ QR совпал с НОВЫМ ожидающим ключом! Теперь можно безопасно нажать «Принять новый ключ»."
                    "matched_old_while_pending" -> "ℹ️ QR совпал со СТАРЫМ ключом контакта (ожидается решение по смене ключа)."
                    else -> "✕ ВНИМАНИЕ: Отсканированный QR НЕ СОВПАЛ с вашим кодом безопасности! Возможна подмена ключа."
                }
                Spacer(modifier = Modifier.height(8.dp))
                Surface(
                    shape = RoundedCornerShape(12.dp),
                    color = if (isPositive) Color(0xFF1B5E20).copy(alpha = 0.2f) else MaterialTheme.colorScheme.errorContainer,
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Text(
                        text = message,
                        style = MaterialTheme.typography.bodySmall,
                        fontWeight = FontWeight.SemiBold,
                        color = if (isPositive) Color(0xFF4CAF50) else MaterialTheme.colorScheme.onErrorContainer,
                        textAlign = TextAlign.Center,
                        modifier = Modifier.padding(12.dp),
                    )
                }
            }

            Spacer(modifier = Modifier.height(10.dp))

            // Stage 3: QR scanner button for in-person Safety Number verification
            Button(
                onClick = { showQrScanner = true },
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
            ) {
                Icon(
                    imageVector = Icons.Filled.QrCodeScanner,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
                Spacer(modifier = Modifier.width(8.dp))
                Text("Сканировать QR для сверки")
            }

            Spacer(modifier = Modifier.height(14.dp))

            // 60 Safety Digits Block (3 columns x 4 rows)
            Card(
                shape = RoundedCornerShape(16.dp),
                colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant.copy(alpha = 0.5f)),
                border = BorderStroke(1.dp, MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f)),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(16.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    Text(
                        text = stringResource(R.string.security_sheet_safety_digits_title),
                        style = MaterialTheme.typography.labelMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        fontWeight = FontWeight.Medium,
                    )

                    Spacer(modifier = Modifier.height(10.dp))

                    if (digitGroups.isNotEmpty()) {
                        // Display in 3 columns of 4 rows, or 2 columns if screen is narrow
                        val rows = digitGroups.chunked(3)
                        rows.forEach { rowGroups ->
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 3.dp),
                                horizontalArrangement = Arrangement.SpaceEvenly,
                            ) {
                                rowGroups.forEach { group ->
                                    Text(
                                        text = group,
                                        fontFamily = FontFamily.Monospace,
                                        fontWeight = FontWeight.SemiBold,
                                        fontSize = 15.sp,
                                        letterSpacing = 1.2.sp,
                                        color = MaterialTheme.colorScheme.onSurface,
                                    )
                                }
                            }
                        }
                    } else {
                        Text(
                            text = securityInfo.safetyNumber,
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.SemiBold,
                            fontSize = 14.sp,
                            color = MaterialTheme.colorScheme.onSurface,
                        )
                    }

                    Spacer(modifier = Modifier.height(10.dp))

                    // Copy numbers button
                    OutlinedButton(
                        onClick = {
                            clipboardManager.setText(AnnotatedString(formattedSafetyString.ifBlank { securityInfo.safetyNumber }))
                            Toast.makeText(
                                context,
                                context.getString(R.string.security_sheet_copied),
                                Toast.LENGTH_SHORT
                            ).show()
                        },
                        modifier = Modifier.padding(top = 4.dp),
                    ) {
                        Icon(
                            imageVector = Icons.Filled.ContentCopy,
                            contentDescription = null,
                            modifier = Modifier.size(16.dp),
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            text = stringResource(R.string.security_sheet_copy_numbers),
                            style = MaterialTheme.typography.labelLarge,
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(16.dp))

            // IP Shield v2 Policy Card (decoupled from Verified badge!)
            val currentPolicy = securityInfo.directP2pPolicy.ifBlank { "never" }
            val isDirectPolicyEnabled = currentPolicy != "never"
            Card(
                shape = RoundedCornerShape(16.dp),
                colors = CardDefaults.cardColors(
                    containerColor = if (isDirectPolicyEnabled)
                        Color(0xFF1B5E20).copy(alpha = 0.14f)
                    else
                        MaterialTheme.colorScheme.primaryContainer.copy(alpha = 0.25f)
                ),
                border = BorderStroke(
                    1.dp,
                    if (isDirectPolicyEnabled) Color(0xFF81C784).copy(alpha = 0.4f)
                    else MaterialTheme.colorScheme.primary.copy(alpha = 0.3f)
                ),
                modifier = Modifier.fillMaxWidth(),
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(14.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(12.dp),
                    ) {
                        Box(
                            modifier = Modifier
                                .size(38.dp)
                                .clip(CircleShape)
                                .background(
                                    if (isDirectPolicyEnabled) Color(0xFF1B5E20) else MaterialTheme.colorScheme.primaryContainer
                                ),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                imageVector = if (isDirectPolicyEnabled) Icons.Filled.VerifiedUser else Icons.Filled.Shield,
                                contentDescription = null,
                                tint = if (isDirectPolicyEnabled) Color(0xFF81C784) else MaterialTheme.colorScheme.onPrimaryContainer,
                                modifier = Modifier.size(20.dp),
                            )
                        }

                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = when (currentPolicy) {
                                    "always_for_media_and_files" -> "⚡ Прямой P2P: Звонки и файлы"
                                    "ask_per_session" -> "🛡️ Защита IP: Спрашивать для сессии"
                                    else -> "🛡️ Защита IP: Всегда через реле"
                                },
                                style = MaterialTheme.typography.titleSmall,
                                fontWeight = FontWeight.SemiBold,
                                color = MaterialTheme.colorScheme.onSurface,
                            )
                            Spacer(modifier = Modifier.height(2.dp))
                            Text(
                                text = "Текстовые сообщения, группы и фоновая синхронизация ВСЕГДА идут только через реле/мосты. Подтверждение ключа не раскрывает ваш IP автоматически.",
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }

                    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.4f))

                    val policyOptions = listOf(
                        Triple("never", "Никогда (только реле)", "IP скрыт всегда — по умолчанию"),
                        Triple("ask_per_session", "Спрашивать на сессию", "Временное разрешение только на 1 звонок/файл"),
                        Triple(
                            "always_for_media_and_files",
                            "Всегда для звонков и файлов",
                            if (isVerified) "Только для интерактивных звонков и крупных файлов"
                            else "Сначала подтвердите код безопасности ниже"
                        ),
                    )
                    policyOptions.forEach { (policyKey, label, desc) ->
                        val enabled = policyKey != "always_for_media_and_files" || isVerified
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            RadioButton(
                                selected = currentPolicy == policyKey,
                                enabled = enabled,
                                onClick = { if (enabled) onSelectDirectP2pPolicy(policyKey) },
                            )
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = label,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (currentPolicy == policyKey) FontWeight.SemiBold else FontWeight.Normal,
                                    color = if (enabled) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.onSurface.copy(alpha = 0.45f),
                                )
                                Text(
                                    text = desc,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = if (enabled) 1f else 0.55f),
                                )
                            }
                        }
                    }
                }
            }

            Spacer(modifier = Modifier.height(16.dp))

            HorizontalDivider(
                color = MaterialTheme.colorScheme.outlineVariant.copy(alpha = 0.5f),
                modifier = Modifier.fillMaxWidth(),
            )

            Spacer(modifier = Modifier.height(14.dp))

            // Trust Switch (Mark as Verified)
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Column(modifier = Modifier.weight(1f).padding(end = 16.dp)) {
                    Text(
                        text = stringResource(R.string.security_sheet_mark_verified),
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Spacer(modifier = Modifier.height(2.dp))
                    Text(
                        text = stringResource(R.string.security_sheet_verified_desc),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }

                Switch(
                    checked = isVerified,
                    onCheckedChange = { checked ->
                        onToggleVerified(checked)
                    },
                )
            }

            Spacer(modifier = Modifier.height(20.dp))

            Button(
                onClick = onDismiss,
                modifier = Modifier.fillMaxWidth(),
            ) {
                Text(stringResource(R.string.security_sheet_close))
            }
        }
    }
}
