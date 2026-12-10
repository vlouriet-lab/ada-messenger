package com.ada.messenger.ui.screens

import android.app.Activity
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.*
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import com.ada.messenger.ui.theme.adaColors
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Keyboard
import androidx.compose.material.icons.outlined.Dialpad
import androidx.compose.material.icons.outlined.Pattern
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.ada.messenger.R
import com.ada.messenger.core.AdaCoreViewModel
import com.ada.messenger.core.PinCheckResult
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * PIN v2 Quick-unlock & Re-Auth screen (Stage 2.1):
 * - Supports 6–12 digit PINs (legacy 4–5 digits still verifiable) AND alphanumeric passphrases.
 * - Blocks system Back navigation when [reauthMode] is active (`BackHandler`).
 * - Monotonic lockout countdown (`elapsedRealtime` + `BOOT_COUNT`), never freezes when a new lockout triggers.
 * - Two-tier anti-bruteforce: Crypto-Shredding PIN vault by default after 5–7 failures (falls back to 86-bit pattern, DB preserved),
 *   or full SecureWipe on 10 failures when explicitly opted in.
 * - Clean PIN cleanly transitions into isolated decoy UI even from [reauthMode].
 */
@Composable
fun PinLoginScreen(
    viewModel: AdaCoreViewModel,
    onSuccess: () -> Unit,
    onUsePattern: () -> Unit,
    reauthMode: Boolean = false,
    onEnterCleanMode: () -> Unit = onSuccess,
) {
    // Stage 2.1: Prevent Back button from bypassing re-authentication!
    BackHandler(enabled = reauthMode) {
        // Intentionally consume Back while locked in reauthMode
    }

    val context = LocalContext.current
    val haptic = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()
    val appLock = viewModel.appLock

    val initialized by viewModel.initialized.collectAsState()
    val patternLoading by viewModel.patternLoading.collectAsState()
    val patternError by viewModel.patternError.collectAsState()

    var pin by remember { mutableStateOf("") }
    var useAlphanumeric by remember { mutableStateOf(appLock.isAlphanumericPin) }
    var showPasscode by remember { mutableStateOf(false) }
    var errorMsg by remember { mutableStateOf<String?>(null) }
    var shakeErr by remember { mutableStateOf(false) }
    var isUnlocking by remember { mutableStateOf(false) }

    // Monotonic brute-force lockout state (survives process death & clock rollback)
    var lockoutSeconds by remember { mutableStateOf(appLock.getPinLockoutRemainingSeconds().toInt()) }

    LaunchedEffect(initialized, reauthMode) {
        if (!reauthMode && initialized) onSuccess()
    }

    LaunchedEffect(patternError) {
        if (patternError != null) {
            errorMsg = patternError
            shakeErr = true
            pin = ""
        }
    }
    LaunchedEffect(shakeErr) {
        if (shakeErr) {
            kotlinx.coroutines.delay(500)
            shakeErr = false
        }
    }

    // Fixed lockout ticker: restarts whenever lockoutSeconds transitions from 0 -> >0!
    LaunchedEffect(lockoutSeconds > 0) {
        while (lockoutSeconds > 0) {
            kotlinx.coroutines.delay(500L)
            val rem = appLock.getPinLockoutRemainingSeconds().toInt()
            lockoutSeconds = rem
            if (rem <= 0) {
                errorMsg = null
            }
        }
    }

    fun submitPin() {
        val candidate = pin.trim()
        if (isUnlocking || candidate.length < 4) return
        scope.launch {
            isUnlocking = true
            val remSec = appLock.getPinLockoutRemainingSeconds()
            if (remSec > 0L) {
                lockoutSeconds = remSec.toInt()
                errorMsg = context.getString(R.string.error_pin_too_many_attempts) + "${remSec}\u0441."
                pin = ""
                isUnlocking = false
                return@launch
            }
            val checkResult = withContext(Dispatchers.IO) {
                appLock.checkPinWithCells(candidate)
            }
            when (checkResult.result) {
                PinCheckResult.REAL -> {
                    val cells = checkResult.realCells
                    if (cells == null) {
                        handlePinFailure(
                            viewModel = viewModel,
                            context = context,
                            onLockout = { sec, msg -> lockoutSeconds = sec; errorMsg = msg },
                            onCryptoShredded = { onUsePattern() },
                        )
                        shakeErr = true
                        pin = ""
                    } else {
                        withContext(Dispatchers.IO) { appLock.resetFailedPinAttempts() }
                        if (reauthMode) {
                            val verified = try {
                                viewModel.verifyPattern(cells)
                            } finally {
                                cells.fill(0)
                            }
                            if (verified) {
                                onSuccess()
                            } else {
                                errorMsg = context.getString(R.string.error_pattern_invalid)
                                shakeErr = true
                                pin = ""
                            }
                        } else {
                            viewModel.loginWithCells(cells)
                        }
                    }
                }
                PinCheckResult.CLEAN -> {
                    withContext(Dispatchers.IO) { appLock.resetFailedPinAttempts() }
                    pin = ""
                    viewModel.enterCleanMode()
                    onEnterCleanMode()
                }
                PinCheckResult.KILL -> {
                    withContext(Dispatchers.IO) { appLock.resetFailedPinAttempts() }
                    pin = ""
                    viewModel.executeKillCode(context as? Activity)
                    return@launch
                }
                PinCheckResult.NONE -> {
                    handlePinFailure(
                        viewModel = viewModel,
                        context = context,
                        onLockout = { sec, msg -> lockoutSeconds = sec; errorMsg = msg },
                        onCryptoShredded = { onUsePattern() },
                    )
                    shakeErr = true
                    pin = ""
                }
            }
            isUnlocking = false
        }
    }

    val shakeOffset by animateFloatAsState(
        targetValue = if (shakeErr) 1f else 0f,
        animationSpec = if (shakeErr) {
            keyframes {
                durationMillis = 400
                0f at 0
                -12f at 50
                12f at 100
                -12f at 150
                12f at 200
                -6f at 280
                6f at 340
                0f at 400
            }
        } else spring(),
        label = "shake",
    )

    Column(
        modifier = Modifier
            .fillMaxSize()
            .statusBarsPadding()
            .navigationBarsPadding()
            .padding(horizontal = 28.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Spacer(Modifier.weight(1f))

        Text(
            text = stringResource(R.string.pin_login_prompt),
            style = MaterialTheme.typography.headlineSmall,
            fontWeight = FontWeight.Medium,
            color = MaterialTheme.colorScheme.onBackground,
        )

        Spacer(Modifier.height(18.dp))

        if (useAlphanumeric) {
            OutlinedTextField(
                value = pin,
                onValueChange = { if (it.length <= 64) { pin = it; errorMsg = null } },
                label = { Text("PIN или пароль") },
                singleLine = true,
                enabled = !isUnlocking && lockoutSeconds <= 0,
                visualTransformation = if (showPasscode) VisualTransformation.None else PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(
                    keyboardType = KeyboardType.Password,
                    imeAction = ImeAction.Done,
                ),
                keyboardActions = KeyboardActions(onDone = { submitPin() }),
                trailingIcon = {
                    IconButton(onClick = { showPasscode = !showPasscode }) {
                        Icon(
                            if (showPasscode) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                            contentDescription = null,
                        )
                    }
                },
                modifier = Modifier
                    .fillMaxWidth()
                    .offset(x = shakeOffset.dp),
            )
            Spacer(Modifier.height(12.dp))
            Button(
                onClick = { submitPin() },
                enabled = !isUnlocking && lockoutSeconds <= 0 && pin.trim().length >= 4,
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
            ) {
                Text(
                    if (lockoutSeconds > 0) "Блокировка: ${lockoutSeconds}с"
                    else stringResource(R.string.button_login)
                )
            }
        } else {
            // Dynamic dots indicator (min 6 slots, expands up to 12 without leaking exact PIN length)
            val displaySlots = maxOf(6, pin.length).coerceAtMost(12)
            Row(
                horizontalArrangement = Arrangement.spacedBy(if (displaySlots > 8) 8.dp else 12.dp),
                modifier = Modifier.offset(x = shakeOffset.dp),
            ) {
                repeat(displaySlots) { idx ->
                    val filled = idx < pin.length
                    Box(
                        modifier = Modifier
                            .size(if (displaySlots > 8) 12.dp else 15.dp)
                            .clip(CircleShape)
                            .background(
                                if (filled) MaterialTheme.colorScheme.primary
                                else MaterialTheme.colorScheme.onBackground.copy(alpha = 0.24f)
                            )
                    )
                }
            }

            Spacer(Modifier.height(8.dp))
            AnimatedErrorText(
                if (lockoutSeconds > 0) "Слишком много попыток. Повторите через ${lockoutSeconds}с."
                else errorMsg
            )

            Spacer(Modifier.height(24.dp))

            PinPad(
                canSubmit = !isUnlocking && lockoutSeconds <= 0 && pin.length >= 4,
                onDigit = { d ->
                    if (!isUnlocking && lockoutSeconds <= 0 && pin.length < 12) {
                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                        pin += d
                        errorMsg = null
                    }
                },
                onBackspace = {
                    if (!isUnlocking && pin.isNotEmpty()) pin = pin.dropLast(1)
                },
                onSubmit = { submitPin() },
            )
        }

        if (useAlphanumeric) {
            Spacer(Modifier.height(8.dp))
            AnimatedErrorText(
                if (lockoutSeconds > 0) "Слишком много попыток. Повторите через ${lockoutSeconds}с."
                else errorMsg
            )
        }

        Spacer(Modifier.height(20.dp))

        if (patternLoading || isUnlocking) {
            CircularProgressIndicator(modifier = Modifier.size(28.dp))
        }

        Spacer(Modifier.height(12.dp))

        Row(
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            TextButton(
                onClick = {
                    useAlphanumeric = !useAlphanumeric
                    pin = ""
                    errorMsg = null
                },
            ) {
                Icon(
                    if (useAlphanumeric) Icons.Outlined.Dialpad else Icons.Outlined.Keyboard,
                    contentDescription = null,
                    modifier = Modifier.size(18.dp),
                )
                Spacer(Modifier.width(6.dp))
                Text(if (useAlphanumeric) "Цифровой PIN" else "Пароль")
            }

            TextButton(
                onClick = {
                    viewModel.clearPatternError()
                    errorMsg = null
                    onUsePattern()
                },
                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.primary),
            ) {
                Icon(Icons.Outlined.Pattern, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(6.dp))
                Text(stringResource(R.string.pin_login_use_pattern))
            }
        }

        Spacer(Modifier.weight(1f))
    }
}

private suspend fun handlePinFailure(
    viewModel: AdaCoreViewModel,
    context: android.content.Context,
    onLockout: (Int, String) -> Unit,
    onCryptoShredded: () -> Unit,
) {
    val appLock = viewModel.appLock
    val delaySec = withContext(Dispatchers.IO) { appLock.recordFailedPinAttempt() }
    val attempts = appLock.failedPinAttempts

    // Stage 2.1 Two-tier Anti-Bruteforce:
    // Tier 2 (high-risk opt-in): full SecureWipe after 10 failures
    if (appLock.wipeOnMaxPinFailures && attempts >= 10) {
        viewModel.executeKillCode(context as? Activity)
        return
    }
    // Tier 1 (safe default): Crypto-Shredding PIN vault after 5–7 failures -> fallback to 86-bit pattern (DB intact!)
    if (!appLock.wipeOnMaxPinFailures && attempts >= appLock.pinCryptoShredThreshold) {
        withContext(Dispatchers.IO) { viewModel.cryptoShredPinVault() }
        onCryptoShredded()
        return
    }

    val msg = if (delaySec > 0) {
        context.getString(R.string.error_pin_too_many_attempts) + "${delaySec}\u0441."
    } else {
        context.getString(R.string.error_pin_incorrect_attempt, attempts)
    }
    onLockout(delaySec.toInt(), msg)
}

// ── PIN pad ───────────────────────────────────────────────────────────────────

@Composable
private fun PinPad(
    canSubmit: Boolean,
    onDigit: (String) -> Unit,
    onBackspace: () -> Unit,
    onSubmit: () -> Unit,
) {
    val rows = listOf(
        listOf("1", "2", "3"),
        listOf("4", "5", "6"),
        listOf("7", "8", "9"),
    )
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        rows.forEach { row ->
            Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                row.forEach { digit ->
                    PinKey(label = digit, onClick = { onDigit(digit) })
                }
            }
        }
        // Bottom row: backspace | 0 | submit (✓)
        Row(horizontalArrangement = Arrangement.spacedBy(20.dp)) {
            PinKeyAction(label = "⌫", enabled = true, onClick = onBackspace)
            PinKey(label = "0", onClick = { onDigit("0") })
            PinKeySubmit(enabled = canSubmit, onClick = onSubmit)
        }
    }
}

@Composable
private fun PinKey(label: String, onClick: () -> Unit) {
    val ada = MaterialTheme.adaColors
    Surface(
        onClick = onClick,
        shape = CircleShape,
        color = ada.cardSurface,
        border = BorderStroke(1.dp, ada.hairline),
        modifier = Modifier.size(72.dp),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                text = label,
                fontSize = 22.sp,
                fontWeight = FontWeight.Medium,
                color = MaterialTheme.colorScheme.onSurface,
            )
        }
    }
}

@Composable
private fun PinKeyAction(label: String, enabled: Boolean, onClick: () -> Unit) {
    Box(
        modifier = Modifier
            .size(72.dp)
            .clip(CircleShape)
            .clickable(enabled = enabled, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            fontSize = 22.sp,
            color = MaterialTheme.colorScheme.onBackground.copy(alpha = if (enabled) 0.85f else 0.3f),
        )
    }
}

@Composable
private fun PinKeySubmit(enabled: Boolean, onClick: () -> Unit) {
    val ada = MaterialTheme.adaColors
    Surface(
        onClick = onClick,
        enabled = enabled,
        shape = CircleShape,
        color = if (enabled) MaterialTheme.colorScheme.primary else ada.cardSurface,
        border = if (enabled) null else BorderStroke(1.dp, ada.hairline),
        modifier = Modifier.size(72.dp),
    ) {
        Box(contentAlignment = Alignment.Center) {
            Text(
                "✓",
                fontSize = 22.sp,
                fontWeight = FontWeight.SemiBold,
                color = if (enabled) MaterialTheme.colorScheme.onPrimary
                else MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.4f),
            )
        }
    }
}

@Composable
private fun AnimatedErrorText(error: String?) {
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 24.dp),
        contentAlignment = Alignment.Center,
    ) {
        if (error != null) {
            Text(
                text = error,
                color = MaterialTheme.colorScheme.error,
                style = MaterialTheme.typography.bodySmall,
                textAlign = TextAlign.Center,
            )
        }
    }
}
