package com.ada.messenger.desktop.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.focusable
import androidx.compose.material3.Surface
import com.ada.messenger.desktop.ui.theme.LocalDesktopColors
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Lock
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay

/**
 * Windows Desktop PIN v2 login screen (Stage 2.1):
 * - Supports 6–12 digit PINs (plus legacy 4–5 digits) AND alphanumeric passphrases.
 * - Explicit submit (Enter / button) so PIN length is never leaked.
 * - Displays active lockout countdown and hardware anchor status (TPM 2.0 vs DPAPI fallback warning).
 */
@Composable
fun PinLoginScreen(
    storedDisplayName: String?,
    patternLoading: Boolean,
    patternError: String?,
    isAlphanumericDefault: Boolean = false,
    anchorBackend: String = "none",
    lockoutRemainingSec: Long = 0L,
    onLogin: (String) -> Unit,
    onUsePattern: () -> Unit,
    onClearError: () -> Unit,
    onNewUser: () -> Unit,
) {
    var pin by remember { mutableStateOf("") }
    var useAlphanumeric by remember(isAlphanumericDefault) { mutableStateOf(isAlphanumericDefault) }
    var localError by remember { mutableStateOf<String?>(null) }
    var lockoutSec by remember(lockoutRemainingSec) { mutableStateOf(lockoutRemainingSec) }
    var showNewUserConfirm by remember { mutableStateOf(false) }
    val focusRequester = remember { FocusRequester() }

    LaunchedEffect(lockoutSec > 0L) {
        while (lockoutSec > 0L) {
            delay(1_000L)
            lockoutSec = (lockoutSec - 1L).coerceAtLeast(0L)
            if (lockoutSec == 0L) localError = null
        }
    }

    val submitPin: () -> Unit = {
        val candidate = pin.trim()
        if (!patternLoading && lockoutSec <= 0L && candidate.length >= 4) {
            onLogin(candidate)
        }
    }

    val appendDigit: (String) -> Unit = { digit ->
        if (!patternLoading && lockoutSec <= 0L && pin.length < 12) {
            pin += digit
            localError = null
            onClearError()
        }
    }

    val removeDigit: () -> Unit = {
        if (pin.isNotEmpty()) {
            pin = pin.dropLast(1)
            localError = null
            onClearError()
        }
    }

    val clearPin: () -> Unit = {
        pin = ""
        localError = null
        onClearError()
    }

    LaunchedEffect(patternError) {
        if (!patternError.isNullOrBlank()) {
            localError = patternError
            pin = ""
        }
    }

    LaunchedEffect(useAlphanumeric) {
        if (!useAlphanumeric) {
            focusRequester.requestFocus()
        }
    }

    val desktopColors = LocalDesktopColors.current
    Box(
        modifier = Modifier
            .fillMaxSize()
            .then(
                if (!useAlphanumeric) {
                    Modifier
                        .focusRequester(focusRequester)
                        .focusable()
                        .onPreviewKeyEvent { event ->
                            if (event.type != KeyEventType.KeyDown || patternLoading || lockoutSec > 0L) {
                                return@onPreviewKeyEvent false
                            }
                            when (event.key) {
                                Key.Zero, Key.NumPad0 -> { appendDigit("0"); true }
                                Key.One, Key.NumPad1 -> { appendDigit("1"); true }
                                Key.Two, Key.NumPad2 -> { appendDigit("2"); true }
                                Key.Three, Key.NumPad3 -> { appendDigit("3"); true }
                                Key.Four, Key.NumPad4 -> { appendDigit("4"); true }
                                Key.Five, Key.NumPad5 -> { appendDigit("5"); true }
                                Key.Six, Key.NumPad6 -> { appendDigit("6"); true }
                                Key.Seven, Key.NumPad7 -> { appendDigit("7"); true }
                                Key.Eight, Key.NumPad8 -> { appendDigit("8"); true }
                                Key.Nine, Key.NumPad9 -> { appendDigit("9"); true }
                                Key.Backspace -> { removeDigit(); true }
                                Key.Delete -> { clearPin(); true }
                                Key.Enter, Key.NumPadEnter -> { submitPin(); true }
                                else -> false
                            }
                        }
                } else {
                    Modifier
                },
            ),
        contentAlignment = Alignment.Center,
    ) {
        Card(
            modifier = Modifier
                .widthIn(min = 300.dp, max = 390.dp)
                .padding(16.dp),
            shape = RoundedCornerShape(20.dp),
            border = BorderStroke(1.dp, desktopColors.hairline),
            colors = CardDefaults.cardColors(
                containerColor = desktopColors.cardSurface,
            ),
        ) {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = 24.dp, vertical = 26.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Surface(
                    shape = RoundedCornerShape(14.dp),
                    color = desktopColors.chatAreaBg,
                    border = BorderStroke(1.dp, desktopColors.hairline),
                    modifier = Modifier.size(48.dp),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Icon(
                            imageVector = Icons.Outlined.Lock,
                            contentDescription = null,
                            tint = MaterialTheme.colorScheme.primary,
                            modifier = Modifier.size(22.dp),
                        )
                    }
                }

                Text(
                    text = "Вход по PIN v2",
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.Bold,
                    textAlign = TextAlign.Center,
                )
                Text(
                    text = if (storedDisplayName.isNullOrBlank()) {
                        "Введите 6–12 цифр или пароль и нажмите «Войти»."
                    } else {
                        "Профиль $storedDisplayName — введите PIN v2 или пароль."
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    textAlign = TextAlign.Center,
                )

                if (anchorBackend == "dpapi_entropy") {
                    SupportStrip(
                        text = "Внимание: TPM 2.0 недоступен — якорь защищён DPAPI + энтропия.",
                        isError = false,
                    )
                }

                if (useAlphanumeric) {
                    OutlinedTextField(
                        value = pin,
                        onValueChange = {
                            if (it.length <= 64) {
                                pin = it
                                localError = null
                                onClearError()
                            }
                        },
                        label = { Text("Пароль / PIN") },
                        singleLine = true,
                        enabled = !patternLoading && lockoutSec <= 0L,
                        visualTransformation = PasswordVisualTransformation(),
                        keyboardOptions = KeyboardOptions(
                            keyboardType = KeyboardType.Password,
                            imeAction = ImeAction.Done,
                        ),
                        keyboardActions = KeyboardActions(onDone = { submitPin() }),
                        modifier = Modifier.fillMaxWidth(),
                    )
                } else {
                    val slotCount = maxOf(6, pin.length).coerceAtMost(12)
                    Row(horizontalArrangement = Arrangement.spacedBy(if (slotCount > 8) 8.dp else 12.dp)) {
                        repeat(slotCount) { index ->
                            Box(
                                modifier = Modifier
                                    .size(if (slotCount > 8) 11.dp else 14.dp)
                                    .background(
                                        color = if (index < pin.length) {
                                            MaterialTheme.colorScheme.primary
                                        } else {
                                            MaterialTheme.colorScheme.onBackground.copy(alpha = 0.18f)
                                        },
                                        shape = CircleShape,
                                    ),
                            )
                        }
                    }

                    PinPad(
                        modifier = Modifier.widthIn(max = 300.dp),
                        enabled = !patternLoading && lockoutSec <= 0L,
                        onDigit = appendDigit,
                        onBackspace = removeDigit,
                        onClear = clearPin,
                    )
                }

                val shownError = if (lockoutSec > 0L) {
                    "Блокировка: повторите через ${lockoutSec}с."
                } else {
                    localError
                }
                if (!shownError.isNullOrBlank()) {
                    SupportStrip(text = shownError, isError = true)
                }

                Button(
                    onClick = submitPin,
                    enabled = !patternLoading && lockoutSec <= 0L && pin.trim().length >= 4,
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(42.dp),
                ) {
                    if (patternLoading) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(18.dp),
                            strokeWidth = 2.dp,
                            color = MaterialTheme.colorScheme.onPrimary,
                        )
                    } else {
                        Text(if (lockoutSec > 0L) "Ожидание ${lockoutSec}с" else "Войти")
                    }
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    TextButton(
                        onClick = {
                            useAlphanumeric = !useAlphanumeric
                            pin = ""
                            localError = null
                        },
                        modifier = Modifier.weight(1f),
                    ) {
                        Text(if (useAlphanumeric) "Цифры (0–9)" else "Пароль (A–Z)")
                    }
                    OutlinedButton(
                        onClick = onUsePattern,
                        enabled = !patternLoading,
                        modifier = Modifier.weight(1f),
                    ) {
                        Text("Рисунок")
                    }
                }

                TextButton(
                    onClick = { showNewUserConfirm = true },
                    enabled = !patternLoading,
                    colors = ButtonDefaults.textButtonColors(
                        contentColor = MaterialTheme.colorScheme.error,
                    ),
                ) {
                    Text("Стереть профиль и создать нового пользователя")
                }
            }
        }
    }

    if (showNewUserConfirm) {
        AlertDialog(
            onDismissRequest = { showNewUserConfirm = false },
            title = { Text("Полное удаление профиля") },
            text = {
                Text(
                    "Будут безвозвратно удалены все локальные базы данных, настройки, логи, PIN-хранилище и ключ TPM 2.0.",
                )
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        showNewUserConfirm = false
                        onNewUser()
                    },
                    colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error),
                ) {
                    Text("Удалить всё")
                }
            },
            dismissButton = {
                TextButton(onClick = { showNewUserConfirm = false }) {
                    Text("Отмена")
                }
            },
        )
    }
}

@Composable
private fun PinPad(
    modifier: Modifier = Modifier,
    enabled: Boolean,
    onDigit: (String) -> Unit,
    onBackspace: () -> Unit,
    onClear: () -> Unit,
) {
    val rows = listOf(
        listOf("1", "2", "3"),
        listOf("4", "5", "6"),
        listOf("7", "8", "9"),
    )

    Column(
        modifier = modifier,
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        rows.forEach { row ->
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                row.forEach { digit ->
                    OutlinedButton(
                        onClick = { onDigit(digit) },
                        enabled = enabled,
                        modifier = Modifier
                            .weight(1f)
                            .height(44.dp),
                    ) {
                        Text(digit, style = MaterialTheme.typography.titleMedium)
                    }
                }
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedButton(
                onClick = onClear,
                enabled = enabled,
                modifier = Modifier
                    .weight(1f)
                    .height(44.dp),
            ) {
                Text("C")
            }
            OutlinedButton(
                onClick = { onDigit("0") },
                enabled = enabled,
                modifier = Modifier
                    .weight(1f)
                    .height(44.dp),
            ) {
                Text("0", style = MaterialTheme.typography.titleMedium)
            }
            OutlinedButton(
                onClick = onBackspace,
                enabled = enabled,
                modifier = Modifier
                    .weight(1f)
                    .height(44.dp),
            ) {
                Text("⌫")
            }
        }
    }
}
