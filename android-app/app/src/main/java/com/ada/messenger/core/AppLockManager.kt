package com.ada.messenger.core

import android.content.Context
import android.content.SharedPreferences
import android.os.Build
import android.os.SystemClock
import android.provider.Settings
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import android.util.Log
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import org.json.JSONObject
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

private const val TAG = "AppLockManager"

private const val PREFS_NAME = "ada_app_lock_v2"
private const val KEY_PIN_ENABLED = "pin_enabled"
private const val KEY_PIN_ALPHANUMERIC = "pin_is_alphanumeric"
private const val KEY_PIN_BUNDLE_BLOB = "pin_bundle_adp3_blob"       // ADPV3 3-slot Plausible Deniability bundle
private const val KEY_PIN_VAULT_BLOB = "pin_vault_blob"              // Legacy ADPV v1 single-slot (read-only migration)
private const val KEY_PROTOCOL_ANCHOR_LEGACY = "ada_protocol_device_anchor"
private const val KEY_PROTOCOL_ANCHOR_IV = "ada_protocol_anchor_ks_iv"
private const val KEY_PROTOCOL_ANCHOR_CT = "ada_protocol_anchor_ks_ct"
private const val KEY_REQUIRE_DEVICE_AUTH_PIN = "pin_require_device_auth"

// Legacy keys scrubbed on migration / wipe
private const val KEY_BIO_ENABLED = "bio_enabled"
private const val KEY_BIO_ENC_CELLS = "bio_enc_cells"
private const val KEY_BIO_ENC_IV = "bio_enc_iv"
private const val KEY_PIN_SALT = "pin_salt"
private const val KEY_PIN_ENC_CELLS = "pin_enc_cells"
private const val KEY_PIN_ENC_IV = "pin_enc_iv"
private const val KEY_CLEAN_PIN_ENABLED = "clean_pin_enabled"
private const val KEY_CLEAN_PIN_SALT = "clean_pin_salt"
private const val KEY_CLEAN_PIN_HASH = "clean_pin_hash"
private const val KEY_KILL_PIN_ENABLED = "kill_pin_enabled"
private const val KEY_KILL_PIN_SALT = "kill_pin_salt"
private const val KEY_KILL_PIN_HASH = "kill_pin_hash"

// Security & privacy preferences
private const val KEY_NOTIF_SHOW_CONTENT = "notif_show_content"
private const val KEY_ALLOW_SCREENSHOTS = "allow_screenshots"
private const val KEY_AUTO_WIPE_DAYS = "auto_wipe_days"
private const val KEY_CACHE_SIZE_MB = "cache_size_mb"
private const val KEY_ATTACHMENT_AGE_DAYS = "attachment_age_days"

// Two-tier PIN anti-bruteforce & periodic pattern recheck (Stage 2.1)
private const val KEY_PIN_SHRED_THRESHOLD = "pin_crypto_shred_threshold"
private const val KEY_WIPE_ON_MAX_PIN_FAIL = "wipe_on_max_pin_failures"
private const val KEY_PIN_WAS_SHREDDED = "pin_was_crypto_shredded"
private const val KEY_PATTERN_RECHECK_DAYS = "pattern_recheck_interval_days"
private const val KEY_LAST_PAT_VERIFIED_WALL = "last_pat_verified_wall_ms"
private const val KEY_LAST_PAT_VERIFIED_MONO = "last_pat_verified_mono_ms"
private const val KEY_LAST_PAT_VERIFIED_BOOT = "last_pat_verified_boot_cnt"

// Monotonic activity & session tracking
private const val KEY_LAST_ACTIVE_MS = "last_active_ms"
private const val KEY_LAST_ACTIVE_MONO_MS = "last_active_mono_ms"
private const val KEY_LAST_ACTIVE_BOOT = "last_active_boot_cnt"
private const val KEY_LAST_UNLOCK_MS = "last_unlock_ms"

// Monotonic brute-force lockout state (PIN + Pattern)
private const val KEY_FAILED_ATTEMPTS = "bf_failed_attempts"
private const val KEY_LOCKED_UNTIL_MS = "bf_locked_until_ms"
private const val KEY_LOCKED_UNTIL_MONO = "bf_locked_until_mono_ms"
private const val KEY_LOCKED_AT_WALL = "bf_locked_at_wall_ms"
private const val KEY_LOCKED_BOOT = "bf_locked_boot_cnt"
private const val KEY_LOCKED_DURATION_SEC = "bf_locked_duration_sec"

private const val KEY_PATTERN_FAILED_ATTEMPTS = "pat_failed_attempts"
private const val KEY_PATTERN_LOCKED_UNTIL_MS = "pat_locked_until_ms"
private const val KEY_PATTERN_LOCKED_UNTIL_MONO = "pat_locked_until_mono_ms"
private const val KEY_PATTERN_LOCKED_AT_WALL = "pat_locked_at_wall_ms"
private const val KEY_PATTERN_LOCKED_BOOT = "pat_locked_boot_cnt"
private const val KEY_PATTERN_LOCKED_DURATION_SEC = "pat_locked_duration_sec"

private const val LEGACY_BIO_KEYSTORE_ALIAS = "ada_bio_key_v1"
private const val ANCHOR_KEYSTORE_ALIAS = "ada_protocol_anchor_ks_v2"
private const val ANCHOR_AUTH_KEYSTORE_ALIAS = "ada_protocol_anchor_auth_ks_v2"
private const val ANDROID_KEYSTORE = "AndroidKeyStore"
private const val AES_GCM_NOPAD = "AES/GCM/NoPadding"
private const val GCM_TAG_SIZE = 128

/** Result of checking which PIN was entered. */
enum class PinCheckResult { REAL, CLEAN, KILL, NONE }

data class PinCheckWithCellsResult(
    val result: PinCheckResult,
    val realCells: ByteArray? = null,
)

data class PinStrengthCheck(
    val valid: Boolean,
    val weakLengthWarning: Boolean = false,
    val reason: String? = null,
)

/**
 * Manages PIN v2 quick unlock (ADPV3 3-slot Plausible Deniability + calibrated Argon2id),
 * hardware-wrapped protocol anchor (StrongBox -> TEE + unlocked-device required),
 * two-tier anti-bruteforce (Crypto-Shredding PIN -> fallback to 86-bit pattern; optional full wipe),
 * periodic pattern re-verification, and monotonic-clock lockout / Auto-Wipe.
 */
class AppLockManager(private val context: Context) {

    private val prefs: SharedPreferences by lazy {
        val masterKey = MasterKey.Builder(context)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        EncryptedSharedPreferences.create(
            context,
            PREFS_NAME,
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM,
        )
    }

    init {
        purgeLegacyQuickUnlockState()
    }

    fun registerPreferenceListener(listener: SharedPreferences.OnSharedPreferenceChangeListener) {
        prefs.registerOnSharedPreferenceChangeListener(listener)
    }

    fun unregisterPreferenceListener(listener: SharedPreferences.OnSharedPreferenceChangeListener) {
        prefs.unregisterOnSharedPreferenceChangeListener(listener)
    }

    private fun currentBootCount(): Int = runCatching {
        Settings.Global.getInt(context.contentResolver, Settings.Global.BOOT_COUNT, 0)
    }.getOrDefault(0)

    // ── Status & Settings ────────────────────────────────────────────────────

    val isPinEnabled: Boolean
        get() = prefs.getBoolean(KEY_PIN_ENABLED, false) &&
            (prefs.contains(KEY_PIN_BUNDLE_BLOB) || prefs.contains(KEY_PIN_VAULT_BLOB))

    val isAlphanumericPin: Boolean
        get() = prefs.getBoolean(KEY_PIN_ALPHANUMERIC, false)

    val isCleanPinEnabled: Boolean
        get() = prefs.getBoolean(KEY_CLEAN_PIN_ENABLED, false)

    val isKillPinEnabled: Boolean
        get() = prefs.getBoolean(KEY_KILL_PIN_ENABLED, false)

    /** Number of wrong PIN attempts before Crypto-Shredding the PIN vault (default 6, range 5..7). */
    var pinCryptoShredThreshold: Int
        get() = prefs.getInt(KEY_PIN_SHRED_THRESHOLD, 6).coerceIn(5, 7)
        set(value) { prefs.edit().putInt(KEY_PIN_SHRED_THRESHOLD, value.coerceIn(5, 7)).commit() }

    /** High-risk opt-in: perform full SecureWipe on 10 failed PIN attempts instead of PIN Crypto-Shredding. */
    var wipeOnMaxPinFailures: Boolean
        get() = prefs.getBoolean(KEY_WIPE_ON_MAX_PIN_FAIL, false)
        set(value) { prefs.edit().putBoolean(KEY_WIPE_ON_MAX_PIN_FAIL, value).commit() }

    /** Set when PIN vault was crypto-shredded so PatternLoginScreen can inform the user. */
    var pinWasCryptoShredded: Boolean
        get() = prefs.getBoolean(KEY_PIN_WAS_SHREDDED, false)
        set(value) { prefs.edit().putBoolean(KEY_PIN_WAS_SHREDDED, value).commit() }

    /** Periodic full pattern re-verification interval in days (default 7; 0 = disabled, 1/3/7 supported). */
    var patternRecheckIntervalDays: Int
        get() = prefs.getInt(KEY_PATTERN_RECHECK_DAYS, 7).coerceAtLeast(0)
        set(value) { prefs.edit().putInt(KEY_PATTERN_RECHECK_DAYS, value.coerceAtLeast(0)).commit() }

    /** Optional binding of hardware protocol anchor to Android device credential / biometric unlock. */
    var requireDeviceAuthForPin: Boolean
        get() = prefs.getBoolean(KEY_REQUIRE_DEVICE_AUTH_PIN, false)
        set(value) { prefs.edit().putBoolean(KEY_REQUIRE_DEVICE_AUTH_PIN, value).commit() }

    // ── Hardware-Wrapped Protocol Anchor (StrongBox -> TEE + Unlocked Device) ──

    private fun getOrCreateAnchorKeystoreKey(requireUserAuth: Boolean): SecretKey {
        val alias = if (requireUserAuth) ANCHOR_AUTH_KEYSTORE_ALIAS else ANCHOR_KEYSTORE_ALIAS
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        if (ks.containsAlias(alias)) {
            (ks.getKey(alias, null) as? SecretKey)?.let { return it }
        }

        fun buildSpec(useStrongBox: Boolean): KeyGenParameterSpec =
            KeyGenParameterSpec.Builder(
                alias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .apply {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                        setUnlockedDeviceRequired(true)
                        if (useStrongBox) {
                            setIsStrongBoxBacked(true)
                        }
                    }
                    if (requireUserAuth) {
                        setUserAuthenticationRequired(true)
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                            setUserAuthenticationParameters(
                                30,
                                KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL,
                            )
                        } else {
                            @Suppress("DEPRECATION")
                            setUserAuthenticationValidityDurationSeconds(30)
                        }
                    } else {
                        setUserAuthenticationRequired(false)
                    }
                }
                .build()

        val keyGen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            try {
                keyGen.init(buildSpec(useStrongBox = true))
                return keyGen.generateKey()
            } catch (e: Exception) {
                Log.i(TAG, "StrongBox unavailable for protocol anchor, falling back to TEE: ${e.message}")
            }
        }
        keyGen.init(buildSpec(useStrongBox = false))
        return keyGen.generateKey()
    }

    private fun saveWrappedProtocolAnchor(anchor: ByteArray) {
        val key = getOrCreateAnchorKeystoreKey(requireDeviceAuthForPin)
        val cipher = Cipher.getInstance(AES_GCM_NOPAD)
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv
        val ct = cipher.doFinal(anchor)
        prefs.edit()
            .putString(KEY_PROTOCOL_ANCHOR_IV, b64(iv))
            .putString(KEY_PROTOCOL_ANCHOR_CT, b64(ct))
            .remove(KEY_PROTOCOL_ANCHOR_LEGACY)
            .commit()
    }

    private fun loadProtocolAnchorOrNull(): ByteArray? {
        val ivB64 = prefs.getString(KEY_PROTOCOL_ANCHOR_IV, null)
        val ctB64 = prefs.getString(KEY_PROTOCOL_ANCHOR_CT, null)
        if (ivB64 != null && ctB64 != null) {
            return runCatching {
                val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
                val alias = if (requireDeviceAuthForPin && ks.containsAlias(ANCHOR_AUTH_KEYSTORE_ALIAS)) {
                    ANCHOR_AUTH_KEYSTORE_ALIAS
                } else {
                    ANCHOR_KEYSTORE_ALIAS
                }
                val key = ks.getKey(alias, null) as? SecretKey ?: return null
                val cipher = Cipher.getInstance(AES_GCM_NOPAD)
                cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(GCM_TAG_SIZE, unb64(ivB64)))
                val decoded = cipher.doFinal(unb64(ctB64))
                decoded.takeIf { it.size == 32 }
            }.onFailure {
                Log.w(TAG, "Hardware protocol anchor unwrap failed: ${it.message}")
            }.getOrNull()
        }

        // One-time migration of legacy anchor into StrongBox/TEE wrapped storage
        val legacy = prefs.getString(KEY_PROTOCOL_ANCHOR_LEGACY, null)
        if (legacy != null) {
            val decoded = runCatching { unb64(legacy) }.getOrNull()
            if (decoded != null && decoded.size == 32) {
                runCatching { saveWrappedProtocolAnchor(decoded) }
                return decoded
            }
        }
        return null
    }

    private fun getOrCreateProtocolAnchor(): ByteArray {
        loadProtocolAnchorOrNull()?.let { return it }
        val fresh = ByteArray(32).also { SecureRandom().nextBytes(it) }
        saveWrappedProtocolAnchor(fresh)
        return fresh
    }

    // ── PIN v2 Validation & 3-Slot Plausible Deniability Vault (ADPV3) ───────

    /**
     * Validate PIN / passphrase strength via `ada-core::crypto::pin_vault::validate_pin_strength`.
     * Default requires 6–12 digits OR 6–64 character alphanumeric passphrase, rejecting trivial PINs.
     */
    fun validatePinStrength(pin: String, allowLegacy4Digit: Boolean = false): PinStrengthCheck {
        val raw = runCatching {
            AdaCore.pinValidateStrengthJson(pin, allowLegacy4Digit)
        }.getOrNull()
        if (raw != null) {
            return runCatching {
                val obj = JSONObject(raw)
                PinStrengthCheck(
                    valid = obj.optBoolean("valid", false),
                    weakLengthWarning = obj.optBoolean("weak_length_warning", false),
                    reason = if (obj.isNull("reason")) null else obj.optString("reason", "").takeIf { it.isNotEmpty() },
                )
            }.getOrElse {
                PinStrengthCheck(false, reason = "Ошибка проверки сложности PIN")
            }
        }
        // Fail-closed local fallback if native library is unavailable
        val trimmed = pin.trim()
        if (trimmed.isEmpty() || trimmed.length != pin.length) {
            return PinStrengthCheck(false, reason = "PIN не должен быть пустым или содержать пробелы")
        }
        val allDigits = trimmed.all { it.isDigit() }
        if (trimmed.length < 4) {
            return PinStrengthCheck(false, reason = "Минимальная длина PIN — 6 цифр")
        }
        if (trimmed.length < 6) {
            return if (allowLegacy4Digit && allDigits) {
                PinStrengthCheck(true, weakLengthWarning = true, reason = "Короткий PIN слабее 6-значного")
            } else {
                PinStrengthCheck(false, weakLengthWarning = true, reason = "Рекомендуется минимум 6 цифр или буквенно-цифровой пароль")
            }
        }
        return PinStrengthCheck(true)
    }

    /**
     * Seal Real PIN (+ optional Clean PIN and Kill PIN) into a fixed-size 3-slot ADPV3
     * Plausible Deniability bundle with device-calibrated Argon2id v2 parameters.
     * Fail-closed: NEVER falls back to legacy PBKDF2.
     */
    fun enablePinBundle(
        realPin: String,
        patternCells: ByteArray,
        cleanPin: String? = null,
        killPin: String? = null,
        allowLegacy4Digit: Boolean = false,
    ) {
        require(patternCells.size == 32) { "expected 32 pattern bytes" }
        val realCheck = validatePinStrength(realPin, allowLegacy4Digit)
        require(realCheck.valid) { realCheck.reason ?: "Ненадёжный PIN" }

        val cleanNorm = cleanPin?.takeIf { it.isNotBlank() }
        val killNorm = killPin?.takeIf { it.isNotBlank() }
        if (cleanNorm != null) {
            val cCheck = validatePinStrength(cleanNorm, allowLegacy4Digit)
            require(cCheck.valid) { "Clean PIN: ${cCheck.reason ?: "ненадёжный PIN"}" }
            require(cleanNorm != realPin) { "Clean PIN не должен совпадать с основным PIN" }
        }
        if (killNorm != null) {
            val kCheck = validatePinStrength(killNorm, allowLegacy4Digit)
            require(kCheck.valid) { "Kill PIN: ${kCheck.reason ?: "ненадёжный PIN"}" }
            require(killNorm != realPin) { "Kill PIN не должен совпадать с основным PIN" }
            require(killNorm != cleanNorm) { "Kill PIN не должен совпадать с Clean PIN" }
        }

        val anchor = getOrCreateProtocolAnchor()
        val bundle = try {
            AdaCore.pinVaultSealBundle(realPin, cleanNorm, killNorm, anchor, patternCells)
                ?: throw IllegalStateException("Не удалось запечатать ADPV3 PIN-хранилище")
        } finally {
            anchor.fill(0)
        }

        val hasAlpha = !realPin.all { it.isDigit() } ||
            (cleanNorm != null && !cleanNorm.all { it.isDigit() }) ||
            (killNorm != null && !killNorm.all { it.isDigit() })

        prefs.edit()
            .putBoolean(KEY_PIN_ENABLED, true)
            .putBoolean(KEY_PIN_ALPHANUMERIC, hasAlpha)
            .putString(KEY_PIN_BUNDLE_BLOB, b64(bundle))
            .putBoolean(KEY_CLEAN_PIN_ENABLED, cleanNorm != null)
            .putBoolean(KEY_KILL_PIN_ENABLED, killNorm != null)
            .putBoolean(KEY_PIN_WAS_SHREDDED, false)
            // Scrub all legacy single-slot / PBKDF2 artifacts
            .remove(KEY_PIN_VAULT_BLOB)
            .remove(KEY_PIN_SALT)
            .remove("pin_hash")
            .remove(KEY_PIN_ENC_CELLS)
            .remove(KEY_PIN_ENC_IV)
            .remove(KEY_CLEAN_PIN_SALT)
            .remove(KEY_CLEAN_PIN_HASH)
            .remove(KEY_KILL_PIN_SALT)
            .remove(KEY_KILL_PIN_HASH)
            .commit()
        Log.i(TAG, "PIN v2 enabled via 3-slot ADPV3 vault (alphanumeric=$hasAlpha)")
    }

    /** Convenience overload for setting/changing the Real PIN (without auxiliary Clean/Kill slots). */
    fun enablePin(pin: String, patternCells: ByteArray, allowLegacy4Digit: Boolean = false) {
        enablePinBundle(
            realPin = pin,
            patternCells = patternCells,
            cleanPin = null,
            killPin = null,
            allowLegacy4Digit = allowLegacy4Digit,
        )
    }

    /** Disable PIN unlock and clear all stored PIN vault material. */
    fun disablePin() {
        prefs.edit()
            .putBoolean(KEY_PIN_ENABLED, false)
            .putBoolean(KEY_PIN_ALPHANUMERIC, false)
            .putBoolean(KEY_CLEAN_PIN_ENABLED, false)
            .putBoolean(KEY_KILL_PIN_ENABLED, false)
            .remove(KEY_PIN_BUNDLE_BLOB)
            .remove(KEY_PIN_VAULT_BLOB)
            .remove(KEY_PIN_SALT)
            .remove("pin_hash")
            .remove(KEY_PIN_ENC_CELLS)
            .remove(KEY_PIN_ENC_IV)
            .remove(KEY_CLEAN_PIN_SALT)
            .remove(KEY_CLEAN_PIN_HASH)
            .remove(KEY_KILL_PIN_SALT)
            .remove(KEY_KILL_PIN_HASH)
            .commit()
        Log.i(TAG, "PIN disabled")
    }

    /**
     * Stage 2.1 Default Tier-1 Anti-Bruteforce: Crypto-Shredding the PIN vault.
     * Destroys the hardware-backed protocol anchor in StrongBox/TEE, the ADPV3 vault blob,
     * and background unlock cells (`ada_bg_cells_v1`), forcing fallback to the full 86-bit
     * visual pattern while keeping `keys.db` and `messages.db` completely intact.
     */
    fun cryptoShredPinVault(identityManager: IdentityManager? = null) {
        Log.w(TAG, "Crypto-shredding PIN vault after failed PIN attempts (databases preserved)")
        runCatching {
            val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
            if (ks.containsAlias(ANCHOR_KEYSTORE_ALIAS)) ks.deleteEntry(ANCHOR_KEYSTORE_ALIAS)
            if (ks.containsAlias(ANCHOR_AUTH_KEYSTORE_ALIAS)) ks.deleteEntry(ANCHOR_AUTH_KEYSTORE_ALIAS)
        }
        prefs.edit()
            .putBoolean(KEY_PIN_ENABLED, false)
            .putBoolean(KEY_PIN_ALPHANUMERIC, false)
            .putBoolean(KEY_CLEAN_PIN_ENABLED, false)
            .putBoolean(KEY_KILL_PIN_ENABLED, false)
            .putBoolean(KEY_PIN_WAS_SHREDDED, true)
            .remove(KEY_PIN_BUNDLE_BLOB)
            .remove(KEY_PIN_VAULT_BLOB)
            .remove(KEY_PROTOCOL_ANCHOR_IV)
            .remove(KEY_PROTOCOL_ANCHOR_CT)
            .remove(KEY_PROTOCOL_ANCHOR_LEGACY)
            .remove(KEY_PIN_SALT)
            .remove("pin_hash")
            .remove(KEY_PIN_ENC_CELLS)
            .remove(KEY_PIN_ENC_IV)
            .remove(KEY_CLEAN_PIN_SALT)
            .remove(KEY_CLEAN_PIN_HASH)
            .remove(KEY_KILL_PIN_SALT)
            .remove(KEY_KILL_PIN_HASH)
            .putInt(KEY_FAILED_ATTEMPTS, 0)
            .putLong(KEY_LOCKED_UNTIL_MS, 0L)
            .putLong(KEY_LOCKED_UNTIL_MONO, 0L)
            .commit()
        identityManager?.clearBackgroundCells()
    }

    fun verifyPinFast(pin: String): Boolean = decryptCellsWithPin(pin) != null

    /**
     * Decrypt 32-byte pattern cells using [pin] via the ADPV3 3-slot bundle (or legacy ADPV v1
     * single-slot envelope during one-time migration). Must be called off the main thread.
     */
    fun decryptCellsWithPin(pin: String): ByteArray? {
        val res = checkPinWithCells(pin)
        return if (res.result == PinCheckResult.REAL) res.realCells else null
    }

    /**
     * Single-pass Plausible Deniability PIN check evaluating all 3 ADPV3 slots without short-circuiting.
     * Must be called on a background thread.
     */
    fun checkPinWithCells(pin: String): PinCheckWithCellsResult = runCatching {
        if (pin.isBlank()) return@runCatching PinCheckWithCellsResult(PinCheckResult.NONE)
        val anchor = loadProtocolAnchorOrNull() ?: return@runCatching PinCheckWithCellsResult(PinCheckResult.NONE)
        try {
            // Primary path: 3-slot ADPV3 bundle
            val bundleB64 = prefs.getString(KEY_PIN_BUNDLE_BLOB, null)
            if (bundleB64 != null) {
                val bundle = unb64(bundleB64)
                val jsonStr = AdaCore.pinVaultUnsealBundleJson(pin, anchor, bundle)
                    ?: return@runCatching PinCheckWithCellsResult(PinCheckResult.NONE)
                val obj = JSONObject(jsonStr)
                return@runCatching when (obj.optString("role", "none")) {
                    "real" -> {
                        val b64Cells = obj.optString("cells_b64", "")
                        val cells = if (b64Cells.isNotEmpty()) unb64(b64Cells) else null
                        if (cells != null && cells.size == 32) {
                            PinCheckWithCellsResult(PinCheckResult.REAL, cells)
                        } else {
                            PinCheckWithCellsResult(PinCheckResult.NONE)
                        }
                    }
                    "clean" -> PinCheckWithCellsResult(PinCheckResult.CLEAN)
                    "kill" -> PinCheckWithCellsResult(PinCheckResult.KILL)
                    else -> PinCheckWithCellsResult(PinCheckResult.NONE)
                }
            }

            // One-time read migration from legacy ADPV v1 single-slot envelope
            val v1BlobB64 = prefs.getString(KEY_PIN_VAULT_BLOB, null)
            if (v1BlobB64 != null) {
                val cells = AdaCore.pinVaultUnseal(pin, anchor, unb64(v1BlobB64))
                if (cells != null && cells.size == 32) {
                    runCatching {
                        enablePinBundle(
                            realPin = pin,
                            patternCells = cells,
                            allowLegacy4Digit = true,
                        )
                        Log.i(TAG, "Migrated legacy ADPV v1 vault to 3-slot ADPV3 bundle")
                    }
                    return@runCatching PinCheckWithCellsResult(PinCheckResult.REAL, cells)
                }
            }
            PinCheckWithCellsResult(PinCheckResult.NONE)
        } finally {
            anchor.fill(0)
        }
    }.onFailure {
        Log.w(TAG, "checkPinWithCells failed: ${it.message}")
    }.getOrDefault(PinCheckWithCellsResult(PinCheckResult.NONE))

    fun checkPin(pin: String): PinCheckResult {
        val res = checkPinWithCells(pin)
        res.realCells?.fill(0)
        return res.result
    }

    fun clearLegacyQuickUnlockState() {
        purgeLegacyQuickUnlockState(logIfChanged = true)
    }

    private fun purgeLegacyQuickUnlockState(logIfChanged: Boolean = false) {
        val hadStoredState = prefs.getBoolean(KEY_BIO_ENABLED, false) ||
            prefs.contains(KEY_BIO_ENC_CELLS) ||
            prefs.contains(KEY_BIO_ENC_IV) ||
            prefs.contains(KEY_PIN_SALT) ||
            prefs.contains(KEY_CLEAN_PIN_HASH) ||
            prefs.contains(KEY_KILL_PIN_HASH)

        prefs.edit()
            .putBoolean(KEY_BIO_ENABLED, false)
            .remove(KEY_BIO_ENC_CELLS)
            .remove(KEY_BIO_ENC_IV)
            .remove(KEY_PIN_SALT)
            .remove(KEY_PIN_ENC_CELLS)
            .remove(KEY_PIN_ENC_IV)
            .remove(KEY_CLEAN_PIN_SALT)
            .remove(KEY_CLEAN_PIN_HASH)
            .remove(KEY_KILL_PIN_SALT)
            .remove(KEY_KILL_PIN_HASH)
            .apply()

        val deletedKey = runCatching {
            val keyStore = KeyStore.getInstance(ANDROID_KEYSTORE).also { it.load(null) }
            if (keyStore.containsAlias(LEGACY_BIO_KEYSTORE_ALIAS)) {
                keyStore.deleteEntry(LEGACY_BIO_KEYSTORE_ALIAS)
                true
            } else {
                false
            }
        }.getOrDefault(false)

        if (logIfChanged && (hadStoredState || deletedKey)) {
            Log.i(TAG, "Legacy quick-unlock / PBKDF2 state purged")
        }
    }

    fun clearAll() {
        disablePin()
        clearLegacyQuickUnlockState()
    }

    // ── Periodic Pattern Re-Verification (Stage 2.1) ─────────────────────────

    /** Record a successful full 86-bit visual pattern authentication. */
    fun recordPatternVerified() {
        prefs.edit()
            .putLong(KEY_LAST_PAT_VERIFIED_WALL, System.currentTimeMillis())
            .putLong(KEY_LAST_PAT_VERIFIED_MONO, SystemClock.elapsedRealtime())
            .putInt(KEY_LAST_PAT_VERIFIED_BOOT, currentBootCount())
            .putBoolean(KEY_PIN_WAS_SHREDDED, false)
            .commit()
    }

    /**
     * Returns true when periodic full pattern re-verification is due (default every 7 days).
     * Resistant to system clock rollback on the same boot.
     */
    fun isPatternRecheckDue(): Boolean {
        val intervalDays = patternRecheckIntervalDays
        if (intervalDays <= 0) return false
        val maxAgeMs = intervalDays * 86_400_000L
        val savedWall = prefs.getLong(KEY_LAST_PAT_VERIFIED_WALL, 0L)
        if (savedWall <= 0L) {
            // Initialize baseline on upgrade so existing users aren't locked out unexpectedly on first launch
            recordPatternVerified()
            return false
        }
        val savedBoot = prefs.getInt(KEY_LAST_PAT_VERIFIED_BOOT, -1)
        val nowBoot = currentBootCount()
        if (savedBoot == nowBoot) {
            val savedMono = prefs.getLong(KEY_LAST_PAT_VERIFIED_MONO, 0L)
            val monoElapsed = SystemClock.elapsedRealtime() - savedMono
            if (monoElapsed >= maxAgeMs) return true
        }
        val nowWall = System.currentTimeMillis()
        // Backward wall-clock tampering triggers pattern re-check safely
        if (nowWall + 60_000L < savedWall) return true
        return (nowWall - savedWall) >= maxAgeMs
    }

    // ── Privacy & Storage Preferences ────────────────────────────────────────

    var notificationShowContent: Boolean
        get() = prefs.getBoolean(KEY_NOTIF_SHOW_CONTENT, true)
        set(value) { prefs.edit().putBoolean(KEY_NOTIF_SHOW_CONTENT, value).apply() }

    var allowScreenshots: Boolean
        get() = prefs.getBoolean(KEY_ALLOW_SCREENSHOTS, false)
        set(value) { prefs.edit().putBoolean(KEY_ALLOW_SCREENSHOTS, value).apply() }

    var autoWipeDays: Int
        get() = prefs.getInt(KEY_AUTO_WIPE_DAYS, 0)
        set(value) { prefs.edit().putInt(KEY_AUTO_WIPE_DAYS, value.coerceAtLeast(0)).apply() }

    var cacheSizeMb: Int
        get() = prefs.getInt(KEY_CACHE_SIZE_MB, 500).coerceIn(50, 10_000)
        set(value) { prefs.edit().putInt(KEY_CACHE_SIZE_MB, value.coerceIn(50, 10_000)).apply() }

    var attachmentAgeDays: Int
        get() = prefs.getInt(KEY_ATTACHMENT_AGE_DAYS, 30).coerceAtLeast(1)
        set(value) { prefs.edit().putInt(KEY_ATTACHMENT_AGE_DAYS, value.coerceAtLeast(1)).apply() }

    var lastActiveMs: Long
        get() = prefs.getLong(KEY_LAST_ACTIVE_MS, System.currentTimeMillis())
        set(value) {
            prefs.edit()
                .putLong(KEY_LAST_ACTIVE_MS, value)
                .putLong(KEY_LAST_ACTIVE_MONO_MS, SystemClock.elapsedRealtime())
                .putInt(KEY_LAST_ACTIVE_BOOT, currentBootCount())
                .apply()
        }

    /** Record foreground user activity with both wall and monotonic clocks. */
    fun recordActivity() {
        lastActiveMs = System.currentTimeMillis()
    }

    /**
     * Check whether Auto-Wipe inactivity timeout has elapsed.
     * Uses `elapsedRealtime` + `BOOT_COUNT` on the same boot so rolling the clock back cannot bypass Auto-Wipe.
     */
    fun isAutoWipeDue(): Boolean {
        val wipeDays = autoWipeDays
        if (wipeDays <= 0) return false
        val maxInactivityMs = wipeDays * 86_400_000L
        val savedWall = prefs.getLong(KEY_LAST_ACTIVE_MS, 0L)
        if (savedWall <= 0L) return false
        val savedBoot = prefs.getInt(KEY_LAST_ACTIVE_BOOT, -1)
        val nowBoot = currentBootCount()
        if (savedBoot == nowBoot) {
            val savedMono = prefs.getLong(KEY_LAST_ACTIVE_MONO_MS, 0L)
            if (savedMono > 0L && (SystemClock.elapsedRealtime() - savedMono) > maxInactivityMs) {
                return true
            }
        }
        val nowWall = System.currentTimeMillis()
        return (nowWall - savedWall) > maxInactivityMs
    }

    var lastUnlockMs: Long
        get() = prefs.getLong(KEY_LAST_UNLOCK_MS, 0L)
        set(value) { prefs.edit().putLong(KEY_LAST_UNLOCK_MS, value).apply() }

    // ── Monotonic Brute-Force Lockout (PIN) ──────────────────────────────────

    var failedPinAttempts: Int
        get() = prefs.getInt(KEY_FAILED_ATTEMPTS, 0)
        set(value) { prefs.edit().putInt(KEY_FAILED_ATTEMPTS, value).commit() }

    var pinLockedUntilMs: Long
        get() = prefs.getLong(KEY_LOCKED_UNTIL_MS, 0L)
        set(value) { prefs.edit().putLong(KEY_LOCKED_UNTIL_MS, value).commit() }

    /**
     * Remaining PIN lockout seconds using monotonic `elapsedRealtime` + `BOOT_COUNT`.
     * Clock rollback NEVER shortens an active lockout!
     */
    fun getPinLockoutRemainingSeconds(): Long = computeLockoutRemainingSeconds(
        wallUntilKey = KEY_LOCKED_UNTIL_MS,
        monoUntilKey = KEY_LOCKED_UNTIL_MONO,
        lockedAtWallKey = KEY_LOCKED_AT_WALL,
        bootKey = KEY_LOCKED_BOOT,
        durationKey = KEY_LOCKED_DURATION_SEC,
    )

    fun recordFailedPinAttempt(): Long {
        val attempts = failedPinAttempts + 1
        failedPinAttempts = attempts
        return if (attempts >= 3) {
            val delaySec = minOf(30L shl (attempts - 3), 3600L)
            persistMonotonicLockout(
                delaySec = delaySec,
                wallUntilKey = KEY_LOCKED_UNTIL_MS,
                monoUntilKey = KEY_LOCKED_UNTIL_MONO,
                lockedAtWallKey = KEY_LOCKED_AT_WALL,
                bootKey = KEY_LOCKED_BOOT,
                durationKey = KEY_LOCKED_DURATION_SEC,
            )
            delaySec
        } else {
            0L
        }
    }

    fun resetFailedPinAttempts() {
        prefs.edit()
            .putInt(KEY_FAILED_ATTEMPTS, 0)
            .putLong(KEY_LOCKED_UNTIL_MS, 0L)
            .putLong(KEY_LOCKED_UNTIL_MONO, 0L)
            .putLong(KEY_LOCKED_AT_WALL, 0L)
            .putLong(KEY_LOCKED_DURATION_SEC, 0L)
            .commit()
    }

    // ── Monotonic Brute-Force Lockout (Pattern) ──────────────────────────────

    var failedPatternAttempts: Int
        get() = prefs.getInt(KEY_PATTERN_FAILED_ATTEMPTS, 0)
        private set(value) { prefs.edit().putInt(KEY_PATTERN_FAILED_ATTEMPTS, value).commit() }

    var patternLockedUntilMs: Long
        get() = prefs.getLong(KEY_PATTERN_LOCKED_UNTIL_MS, 0L)
        private set(value) { prefs.edit().putLong(KEY_PATTERN_LOCKED_UNTIL_MS, value).commit() }

    fun getPatternLockoutRemainingSeconds(): Long = computeLockoutRemainingSeconds(
        wallUntilKey = KEY_PATTERN_LOCKED_UNTIL_MS,
        monoUntilKey = KEY_PATTERN_LOCKED_UNTIL_MONO,
        lockedAtWallKey = KEY_PATTERN_LOCKED_AT_WALL,
        bootKey = KEY_PATTERN_LOCKED_BOOT,
        durationKey = KEY_PATTERN_LOCKED_DURATION_SEC,
    )

    fun recordFailedPatternAttempt(): Long {
        val attempts = failedPatternAttempts + 1
        failedPatternAttempts = attempts
        return if (attempts >= 3) {
            val delaySec = minOf(30L shl (attempts - 3), 3600L)
            persistMonotonicLockout(
                delaySec = delaySec,
                wallUntilKey = KEY_PATTERN_LOCKED_UNTIL_MS,
                monoUntilKey = KEY_PATTERN_LOCKED_UNTIL_MONO,
                lockedAtWallKey = KEY_PATTERN_LOCKED_AT_WALL,
                bootKey = KEY_PATTERN_LOCKED_BOOT,
                durationKey = KEY_PATTERN_LOCKED_DURATION_SEC,
            )
            delaySec
        } else {
            0L
        }
    }

    fun resetFailedPatternAttempts() {
        prefs.edit()
            .putInt(KEY_PATTERN_FAILED_ATTEMPTS, 0)
            .putLong(KEY_PATTERN_LOCKED_UNTIL_MS, 0L)
            .putLong(KEY_PATTERN_LOCKED_UNTIL_MONO, 0L)
            .putLong(KEY_PATTERN_LOCKED_AT_WALL, 0L)
            .putLong(KEY_PATTERN_LOCKED_DURATION_SEC, 0L)
            .commit()
    }

    private fun persistMonotonicLockout(
        delaySec: Long,
        wallUntilKey: String,
        monoUntilKey: String,
        lockedAtWallKey: String,
        bootKey: String,
        durationKey: String,
    ) {
        val nowWall = System.currentTimeMillis()
        val nowMono = SystemClock.elapsedRealtime()
        val delayMs = delaySec * 1000L
        prefs.edit()
            .putLong(wallUntilKey, nowWall + delayMs)
            .putLong(monoUntilKey, nowMono + delayMs)
            .putLong(lockedAtWallKey, nowWall)
            .putInt(bootKey, currentBootCount())
            .putLong(durationKey, delaySec)
            .commit()
    }

    private fun computeLockoutRemainingSeconds(
        wallUntilKey: String,
        monoUntilKey: String,
        lockedAtWallKey: String,
        bootKey: String,
        durationKey: String,
    ): Long {
        val durationSec = prefs.getLong(durationKey, 0L)
        val wallUntil = prefs.getLong(wallUntilKey, 0L)
        val monoUntil = prefs.getLong(monoUntilKey, 0L)
        if (durationSec <= 0L && wallUntil <= 0L && monoUntil <= 0L) return 0L

        val savedBoot = prefs.getInt(bootKey, -1)
        val nowBoot = currentBootCount()
        if (savedBoot == nowBoot && monoUntil > 0L) {
            val remMs = monoUntil - SystemClock.elapsedRealtime()
            return if (remMs > 0L) (remMs + 999L) / 1000L else 0L
        }

        // Device rebooted while locked: re-anchor monotonic deadline so clock rollback cannot bypass
        val nowWall = System.currentTimeMillis()
        val lockedAtWall = prefs.getLong(lockedAtWallKey, 0L)
        val remMs = when {
            lockedAtWall > 0L && nowWall < lockedAtWall -> durationSec * 1000L // clock rolled back -> enforce full delay
            wallUntil > nowWall -> minOf(wallUntil - nowWall, durationSec.coerceAtLeast(30L) * 1000L)
            else -> 0L
        }
        if (remMs > 0L) {
            val remSec = (remMs + 999L) / 1000L
            persistMonotonicLockout(remSec, wallUntilKey, monoUntilKey, lockedAtWallKey, bootKey, durationKey)
            return remSec
        }
        return 0L
    }

    private fun b64(bytes: ByteArray) = Base64.encodeToString(bytes, Base64.NO_WRAP)
    private fun unb64(s: String): ByteArray = Base64.decode(s, Base64.NO_WRAP)
}
