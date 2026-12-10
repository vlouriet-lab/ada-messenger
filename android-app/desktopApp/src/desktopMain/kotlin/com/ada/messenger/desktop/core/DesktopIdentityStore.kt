package com.ada.messenger.desktop.core

import org.json.JSONObject
import java.io.RandomAccessFile
import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.Paths
import java.nio.file.attribute.AclEntry
import java.nio.file.attribute.AclEntryPermission
import java.nio.file.attribute.AclEntryType
import java.nio.file.attribute.AclFileAttributeView
import java.nio.file.attribute.FileOwnerAttributeView
import java.security.SecureRandom
import java.util.Base64
import java.util.EnumSet

enum class DesktopPinRole { REAL, CLEAN, KILL, NONE }

data class DesktopPinCheckResult(
    val role: DesktopPinRole,
    val realCells: ByteArray? = null,
)

data class DesktopPinStrength(
    val valid: Boolean,
    val weakLengthWarning: Boolean = false,
    val reason: String? = null,
)

data class StoredIdentityMeta(
    val displayName: String,
    val peerId: String,
    val connectionProfile: String = DEFAULT_DESKTOP_CONNECTION_PROFILE,
)

/**
 * Windows Desktop Identity & PIN v2 Vault Store (Stage 2.1 & 2.2):
 * - Hardware anchor hierarchy: 1) Windows TPM 2.0 (`NCrypt` / `MS_PLATFORM_CRYPTO_PROVIDER`)
 *   -> 2) DPAPI + `pOptionalEntropy(MachineGuid || profile_salt)` + owner-only NTFS DACL.
 *   NEVER falls back to plaintext on disk!
 * - Optional Session-only RAM PIN («Сессионный PIN до перезагрузки ПК»): zero secrets at rest.
 * - 3-slot Plausible Deniability `ADPV3` bundle (Real + Clean/Dummy + Kill/Dummy) with
 *   device-calibrated desktop Argon2id (up to 256 MiB / t=4..6).
 * - Two-tier anti-bruteforce: Crypto-Shredding PIN + TPM key after 6 wrong PINs (DB intact -> pattern),
 *   or full secure wipe after 10 wrong PINs when opted in.
 * - Monotonic lockout & periodic 7-day pattern re-verification.
 */
class DesktopIdentityStore private constructor(private val baseDir: Path) {
    private val metaPath = baseDir.resolve("identity.json")
    private val pinUnlockPath = baseDir.resolve("pin_unlock.json")
    private val pinVaultPath = baseDir.resolve("pin_vault.bin")
    private val pinMetaPath = baseDir.resolve("pin_meta.json")
    private val protocolAnchorPath = baseDir.resolve("protocol_device_anchor.bin")
    private val anchorSaltPath = baseDir.resolve("anchor_profile.salt")
    val coreDataDir: Path = baseDir.resolve("core")

    // In-memory session-only PIN vault (Zero-Secret-At-Rest on powered-off PC)
    @Volatile
    private var sessionRamAnchor: ByteArray? = null
    @Volatile
    private var sessionRamBundle: ByteArray? = null
    @Volatile
    private var sessionPinAlphanumeric: Boolean = false
    @Volatile
    private var sessionCleanEnabled: Boolean = false
    @Volatile
    private var sessionKillEnabled: Boolean = false

    // Monotonic in-process lockout anchor (resists system clock rollback)
    @Volatile
    private var lockoutMonoDeadlineNs: Long = 0L

    /** Active anchor protection backend: `"tpm2"`, `"dpapi_entropy"`, `"session_ram"`, or `"none"`. */
    @Volatile
    var anchorBackend: String = "none"
        private set

    init {
        Files.createDirectories(baseDir)
        Files.createDirectories(coreDataDir)
        // Scrub legacy plaintext/PBKDF2 PIN files if migrated
        if (Files.isRegularFile(pinVaultPath)) {
            runCatching { secureDeleteFile(pinUnlockPath) }
        }
        detectCurrentAnchorBackend()
    }

    private fun detectCurrentAnchorBackend() {
        if (sessionRamAnchor != null && sessionRamBundle != null) {
            anchorBackend = "session_ram"
            return
        }
        if (Files.isRegularFile(protocolAnchorPath)) {
            val head = runCatching { Files.readAllBytes(protocolAnchorPath) }.getOrNull()
            anchorBackend = when {
                head != null && head.size >= 4 && head[0] == 'A'.code.toByte() && head[1] == 'D'.code.toByte() && head[2] == 'T'.code.toByte() && head[3] == 'M'.code.toByte() -> "tpm2"
                head != null && head.size >= 4 && head[0] == 'A'.code.toByte() && head[1] == 'D'.code.toByte() && head[2] == 'D'.code.toByte() && head[3] == 'P'.code.toByte() -> "dpapi_entropy"
                else -> "dpapi_entropy"
            }
        } else {
            anchorBackend = "none"
        }
    }

    private fun getOrCreateAnchorProfileSalt(): ByteArray {
        if (Files.isRegularFile(anchorSaltPath)) {
            val existing = Files.readAllBytes(anchorSaltPath)
            if (existing.size == 16) return existing
        }
        val fresh = ByteArray(16).also(SecureRandom()::nextBytes)
        Files.createDirectories(baseDir)
        Files.write(anchorSaltPath, fresh)
        applyOwnerOnlyNtfsAcl(anchorSaltPath)
        return fresh
    }

    /**
     * Load or create the 32-byte desktop protocol anchor via:
     * 1) TPM 2.0 (`ADTM`) -> 2) DPAPI + Entropy (`ADDP`) + strict NTFS DACL.
     * Fails closed with an exception if hardware protection fails (NEVER writes plaintext!).
     */
    private fun getOrCreateHardwareProtocolAnchor(): ByteArray {
        val salt = getOrCreateAnchorProfileSalt()
        if (Files.isRegularFile(protocolAnchorPath)) {
            val blob = Files.readAllBytes(protocolAnchorPath)
            val jsonStr = DesktopAdaCore.desktopAnchorUnprotectJson(blob, salt)
                ?: throw IllegalStateException("Не удалось расшифровать аппаратный якорь PIN (TPM/DPAPI).")
            val obj = JSONObject(jsonStr)
            val pt = Base64.getDecoder().decode(obj.getString("plaintext_b64"))
            val backend = obj.optString("backend", "dpapi_entropy")
            require(pt.size == 32) { "Повреждённый аппаратный якорь PIN." }
            anchorBackend = backend
            // Migrate legacy untagged DPAPI blob to tagged ADTM/ADDP on first read
            if (blob.size < 4 || (blob[0] != 'A'.code.toByte() || blob[1] != 'D'.code.toByte())) {
                runCatching { protectAndPersistHardwareAnchor(pt, salt) }
            }
            return pt
        }
        val fresh = ByteArray(32).also(SecureRandom()::nextBytes)
        protectAndPersistHardwareAnchor(fresh, salt)
        return fresh
    }

    private fun protectAndPersistHardwareAnchor(plaintext: ByteArray, salt: ByteArray) {
        val jsonStr = DesktopAdaCore.desktopAnchorProtectJson(plaintext, salt)
            ?: throw IllegalStateException("Аппаратная защита PIN (TPM 2.0 / DPAPI) недоступна. Открытое хранение запрещено.")
        val obj = JSONObject(jsonStr)
        val blob = Base64.getDecoder().decode(obj.getString("blob_b64"))
        anchorBackend = obj.optString("backend", "dpapi_entropy")
        Files.createDirectories(baseDir)
        Files.write(protocolAnchorPath, blob)
        applyOwnerOnlyNtfsAcl(protocolAnchorPath)
    }

    private fun applyOwnerOnlyNtfsAcl(path: Path) {
        runCatching {
            val ownerView = Files.getFileAttributeView(path, FileOwnerAttributeView::class.java) ?: return
            val aclView = Files.getFileAttributeView(path, AclFileAttributeView::class.java) ?: return
            val owner = ownerView.owner ?: return
            val ownerOnly = AclEntry.newBuilder()
                .setType(AclEntryType.ALLOW)
                .setPrincipal(owner)
                .setPermissions(EnumSet.allOf(AclEntryPermission::class.java))
                .build()
            aclView.acl = listOf(ownerOnly)
        }
    }

    // ── Identity Metadata ────────────────────────────────────────────────────

    fun hasStoredIdentity(): Boolean = Files.isRegularFile(metaPath)

    fun loadIdentityMeta(): StoredIdentityMeta? {
        if (!hasStoredIdentity()) return null
        return runCatching {
            val json = JSONObject(Files.readString(metaPath))
            val displayName = json.optString("displayName", "").trim()
            val peerId = json.optString("peerId", "").trim()
            val connectionProfile = normalizeConnectionProfile(
                json.optString("connectionProfile", DEFAULT_DESKTOP_CONNECTION_PROFILE),
            )
            if (displayName.isBlank() || peerId.isBlank()) null
            else StoredIdentityMeta(displayName, peerId, connectionProfile)
        }.getOrNull()
    }

    fun saveIdentityMeta(
        peerId: String,
        displayName: String,
        connectionProfile: String = DEFAULT_DESKTOP_CONNECTION_PROFILE,
    ) {
        Files.createDirectories(baseDir)
        val json = JSONObject()
            .put("displayName", displayName)
            .put("peerId", peerId)
            .put("connectionProfile", normalizeConnectionProfile(connectionProfile))
        Files.writeString(metaPath, json.toString(2))
    }

    fun updateConnectionProfile(connectionProfile: String) {
        val current = loadIdentityMeta() ?: return
        saveIdentityMeta(current.peerId, current.displayName, connectionProfile)
    }

    // ── PIN v2 Status & Strength ─────────────────────────────────────────────

    fun isSessionPinActive(): Boolean = sessionRamAnchor != null && sessionRamBundle != null

    fun isPinEnabled(): Boolean = isSessionPinActive() || Files.isRegularFile(pinVaultPath)

    fun isAlphanumericPin(): Boolean {
        if (isSessionPinActive()) return sessionPinAlphanumeric
        return loadPinMeta().optBoolean("alphanumeric", false)
    }

    fun isCleanPinEnabled(): Boolean {
        if (isSessionPinActive()) return sessionCleanEnabled
        return loadPinMeta().optBoolean("cleanEnabled", false)
    }

    fun isKillPinEnabled(): Boolean {
        if (isSessionPinActive()) return sessionKillEnabled
        return loadPinMeta().optBoolean("killEnabled", false)
    }

    fun wasPinCryptoShredded(): Boolean = loadPinMeta().optBoolean("pinCryptoShredded", false)

    fun validatePinStrength(pin: String, allowLegacy4Digit: Boolean = false): DesktopPinStrength {
        val raw = runCatching { DesktopAdaCore.pinValidateStrengthJson(pin, allowLegacy4Digit) }.getOrNull()
        if (raw != null) {
            return runCatching {
                val obj = JSONObject(raw)
                DesktopPinStrength(
                    valid = obj.optBoolean("valid", false),
                    weakLengthWarning = obj.optBoolean("weak_length_warning", false),
                    reason = if (obj.isNull("reason")) null else obj.optString("reason", "").takeIf { it.isNotEmpty() },
                )
            }.getOrElse { DesktopPinStrength(false, reason = "Ошибка проверки сложности PIN") }
        }
        val trimmed = pin.trim()
        if (trimmed.length < 6 && !(allowLegacy4Digit && trimmed.length in 4..5 && trimmed.all(Char::isDigit))) {
            return DesktopPinStrength(false, weakLengthWarning = true, reason = "Рекомендуется минимум 6 цифр или пароль от 6 символов")
        }
        return DesktopPinStrength(true)
    }

    /**
     * Seal a 3-slot Plausible Deniability `ADPV3` PIN bundle (Real + optional Clean + optional Kill).
     * When [sessionOnly] is true, stores both the anchor and ADPV3 bundle ONLY in RAM (Zero-Secret-At-Rest).
     * Fail-closed: NEVER falls back to legacy PBKDF2 or plaintext anchor.
     */
    fun enablePinBundle(
        realPin: String,
        patternCells: ByteArray,
        cleanPin: String? = null,
        killPin: String? = null,
        sessionOnly: Boolean = false,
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

        val hasAlpha = !realPin.all(Char::isDigit) ||
            (cleanNorm != null && !cleanNorm.all(Char::isDigit)) ||
            (killNorm != null && !killNorm.all(Char::isDigit))

        if (sessionOnly) {
            // Wipe any persisted disk PIN vault so powered-off PC holds zero PIN secrets!
            clearPersistedPinFiles(deleteTpmKey = false)
            val ramAnchor = ByteArray(32).also(SecureRandom()::nextBytes)
            val bundle = DesktopAdaCore.pinVaultSealBundle(realPin, cleanNorm, killNorm, ramAnchor, patternCells)
                ?: throw IllegalStateException("Не удалось запечатать сессионный ADPV3 PIN.")
            sessionRamAnchor?.fill(0)
            sessionRamAnchor = ramAnchor
            sessionRamBundle = bundle
            sessionPinAlphanumeric = hasAlpha
            sessionCleanEnabled = cleanNorm != null
            sessionKillEnabled = killNorm != null
            anchorBackend = "session_ram"
            updatePinMeta {
                put("pinCryptoShredded", false)
                put("failedPinAttempts", 0)
                put("lockedUntilMs", 0L)
            }
            return
        }

        clearSessionRamPin()
        val anchor = getOrCreateHardwareProtocolAnchor()
        val bundle = try {
            DesktopAdaCore.pinVaultSealBundle(realPin, cleanNorm, killNorm, anchor, patternCells)
                ?: throw IllegalStateException("Не удалось запечатать ADPV3 PIN-хранилище.")
        } finally {
            anchor.fill(0)
        }

        Files.createDirectories(baseDir)
        Files.write(pinVaultPath, bundle)
        applyOwnerOnlyNtfsAcl(pinVaultPath)
        secureDeleteFile(pinUnlockPath)
        updatePinMeta {
            put("alphanumeric", hasAlpha)
            put("cleanEnabled", cleanNorm != null)
            put("killEnabled", killNorm != null)
            put("pinCryptoShredded", false)
            put("failedPinAttempts", 0)
            put("lockedUntilMs", 0L)
        }
    }

    fun enablePin(pin: String, patternCells: ByteArray, allowLegacy4Digit: Boolean = false) {
        enablePinBundle(
            realPin = pin,
            patternCells = patternCells,
            cleanPin = null,
            killPin = null,
            sessionOnly = false,
            allowLegacy4Digit = allowLegacy4Digit,
        )
    }

    fun disablePin() {
        clearSessionRamPin()
        clearPersistedPinFiles(deleteTpmKey = false)
        anchorBackend = "none"
        updatePinMeta {
            put("alphanumeric", false)
            put("cleanEnabled", false)
            put("killEnabled", false)
        }
    }

    /**
     * Tier-1 default anti-bruteforce: Crypto-Shred PIN vault & TPM 2.0 key while preserving DBs.
     */
    fun cryptoShredPinVault() {
        clearSessionRamPin()
        clearPersistedPinFiles(deleteTpmKey = true)
        anchorBackend = "none"
        lockoutMonoDeadlineNs = 0L
        updatePinMeta {
            put("alphanumeric", false)
            put("cleanEnabled", false)
            put("killEnabled", false)
            put("pinCryptoShredded", true)
            put("failedPinAttempts", 0)
            put("lockedUntilMs", 0L)
        }
    }

    /**
     * Evaluate all 3 slots of the ADPV3 bundle without short-circuiting.
     */
    fun checkPinWithCells(pin: String): DesktopPinCheckResult {
        if (!isPinEnabled() || pin.isBlank()) return DesktopPinCheckResult(DesktopPinRole.NONE)

        // Session RAM PIN path
        val ramAnchor = sessionRamAnchor
        val ramBundle = sessionRamBundle
        if (ramAnchor != null && ramBundle != null) {
            return unsealBundleJson(pin, ramAnchor, ramBundle)
        }

        if (!Files.isRegularFile(pinVaultPath)) return DesktopPinCheckResult(DesktopPinRole.NONE)
        val anchor = runCatching { getOrCreateHardwareProtocolAnchor() }.getOrNull()
            ?: return DesktopPinCheckResult(DesktopPinRole.NONE)
        return try {
            val bytes = Files.readAllBytes(pinVaultPath)
            // ADPV3 3-slot bundle
            if (bytes.size >= 7 &&
                bytes[0] == 'A'.code.toByte() &&
                bytes[1] == 'D'.code.toByte() &&
                bytes[2] == 'P'.code.toByte() &&
                bytes[3] == '3'.code.toByte()
            ) {
                return unsealBundleJson(pin, anchor, bytes)
            }
            // One-time migration read from legacy single-slot ADPV v1/v2
            val unsealed = runCatching { DesktopAdaCore.pinVaultUnseal(pin, anchor, bytes) }.getOrNull()
            if (unsealed != null && unsealed.size == 32) {
                runCatching {
                    enablePinBundle(realPin = pin, patternCells = unsealed, allowLegacy4Digit = true)
                }
                DesktopPinCheckResult(DesktopPinRole.REAL, unsealed)
            } else {
                DesktopPinCheckResult(DesktopPinRole.NONE)
            }
        } finally {
            anchor.fill(0)
        }
    }

    fun decryptCellsWithPin(pin: String): ByteArray? {
        val res = checkPinWithCells(pin)
        return if (res.role == DesktopPinRole.REAL) res.realCells else null
    }

    private fun unsealBundleJson(pin: String, anchor: ByteArray, bundle: ByteArray): DesktopPinCheckResult {
        val raw = runCatching { DesktopAdaCore.pinVaultUnsealBundleJson(pin, anchor, bundle) }.getOrNull()
            ?: return DesktopPinCheckResult(DesktopPinRole.NONE)
        return runCatching {
            val obj = JSONObject(raw)
            when (obj.optString("role", "none")) {
                "real" -> {
                    val b64 = obj.optString("cells_b64", "")
                    val cells = if (b64.isNotEmpty()) Base64.getDecoder().decode(b64) else null
                    if (cells != null && cells.size == 32) {
                        DesktopPinCheckResult(DesktopPinRole.REAL, cells)
                    } else {
                        DesktopPinCheckResult(DesktopPinRole.NONE)
                    }
                }
                "clean" -> DesktopPinCheckResult(DesktopPinRole.CLEAN)
                "kill" -> DesktopPinCheckResult(DesktopPinRole.KILL)
                else -> DesktopPinCheckResult(DesktopPinRole.NONE)
            }
        }.getOrDefault(DesktopPinCheckResult(DesktopPinRole.NONE))
    }

    // ── Monotonic Lockout & Periodic Pattern Recheck ─────────────────────────

    fun failedPinAttempts(): Int = loadPinMeta().optInt("failedPinAttempts", 0)

    fun pinLockoutRemainingSeconds(): Long {
        val nowNs = System.nanoTime()
        if (lockoutMonoDeadlineNs > nowNs) {
            return ((lockoutMonoDeadlineNs - nowNs) / 1_000_000_000L) + 1L
        }
        val meta = loadPinMeta()
        val wallUntil = meta.optLong("lockedUntilMs", 0L)
        val lockedAt = meta.optLong("lockedAtWallMs", 0L)
        val durationSec = meta.optLong("lockedDurationSec", 0L)
        val nowWall = System.currentTimeMillis()
        val remMs = when {
            durationSec > 0L && lockedAt > 0L && nowWall < lockedAt -> durationSec * 1000L // clock rolled back
            wallUntil > nowWall -> minOf(wallUntil - nowWall, durationSec.coerceAtLeast(30L) * 1000L)
            else -> 0L
        }
        if (remMs > 0L) {
            lockoutMonoDeadlineNs = nowNs + remMs * 1_000_000L
            return (remMs + 999L) / 1000L
        }
        return 0L
    }

    fun recordFailedPinAttempt(): Long {
        val attempts = failedPinAttempts() + 1
        val delaySec = if (attempts >= 3) minOf(30L shl (attempts - 3), 3600L) else 0L
        val nowWall = System.currentTimeMillis()
        if (delaySec > 0L) {
            lockoutMonoDeadlineNs = System.nanoTime() + delaySec * 1_000_000_000L
        }
        updatePinMeta {
            put("failedPinAttempts", attempts)
            put("lockedUntilMs", if (delaySec > 0L) nowWall + delaySec * 1000L else 0L)
            put("lockedAtWallMs", if (delaySec > 0L) nowWall else 0L)
            put("lockedDurationSec", delaySec)
        }
        return delaySec
    }

    fun resetFailedPinAttempts() {
        lockoutMonoDeadlineNs = 0L
        updatePinMeta {
            put("failedPinAttempts", 0)
            put("lockedUntilMs", 0L)
            put("lockedAtWallMs", 0L)
            put("lockedDurationSec", 0L)
        }
    }

    fun recordPatternVerified() {
        updatePinMeta {
            put("lastPatternVerifiedMs", System.currentTimeMillis())
            put("pinCryptoShredded", false)
        }
    }

    fun isPatternRecheckDue(intervalDays: Int): Boolean {
        if (intervalDays <= 0) return false
        val saved = loadPinMeta().optLong("lastPatternVerifiedMs", 0L)
        if (saved <= 0L) {
            recordPatternVerified()
            return false
        }
        val now = System.currentTimeMillis()
        if (now + 60_000L < saved) return true
        return (now - saved) >= intervalDays * 86_400_000L
    }

    // ── Complete Profile Wipe (Stage 2.2: Kill PIN & createNewUser) ──────────

    fun deleteAll() {
        clearSessionRamPin()
        clearPersistedPinFiles(deleteTpmKey = true)
        secureDeleteFile(metaPath)
        secureDeleteFile(pinMetaPath)
        anchorBackend = "none"
    }

    /**
     * Full irreversible wipe of the desktop profile: closes/deletes TPM key, `coreDataDir`
     * (SQLCipher DBs + WAL/SHM + salt + cached transfers), `desktop-settings.json`, logs,
     * PIN vault, and protocol anchor. Caller MUST close `DesktopAdaCore` first!
     */
    fun secureWipeEverything(preferencesStore: DesktopPreferencesStore? = null) {
        clearSessionRamPin()
        DesktopAdaCore.desktopAnchorDeleteTpm()
        DesktopCallLog.wipeLogs(coreDataDir)
        preferencesStore?.deleteAll()
        secureDeleteFile(baseDir.resolve("desktop-settings.json"))
        secureDeleteFile(metaPath)
        secureDeleteFile(pinVaultPath)
        secureDeleteFile(pinUnlockPath)
        secureDeleteFile(pinMetaPath)
        secureDeleteFile(protocolAnchorPath)
        secureDeleteFile(anchorSaltPath)
        secureDeleteDirectoryContents(coreDataDir)
        anchorBackend = "none"
        lockoutMonoDeadlineNs = 0L
    }

    private fun clearSessionRamPin() {
        sessionRamAnchor?.fill(0)
        sessionRamAnchor = null
        sessionRamBundle?.fill(0)
        sessionRamBundle = null
        sessionPinAlphanumeric = false
        sessionCleanEnabled = false
        sessionKillEnabled = false
    }

    private fun clearPersistedPinFiles(deleteTpmKey: Boolean) {
        if (deleteTpmKey) {
            DesktopAdaCore.desktopAnchorDeleteTpm()
        }
        secureDeleteFile(pinVaultPath)
        secureDeleteFile(pinUnlockPath)
        secureDeleteFile(protocolAnchorPath)
        secureDeleteFile(anchorSaltPath)
    }

    private fun loadPinMeta(): JSONObject {
        if (!Files.isRegularFile(pinMetaPath)) return JSONObject()
        return runCatching { JSONObject(Files.readString(pinMetaPath)) }.getOrDefault(JSONObject())
    }

    private fun updatePinMeta(block: JSONObject.() -> Unit) {
        val obj = loadPinMeta()
        obj.block()
        runCatching {
            Files.createDirectories(baseDir)
            Files.writeString(pinMetaPath, obj.toString(2))
            applyOwnerOnlyNtfsAcl(pinMetaPath)
        }
    }

    private fun secureDeleteFile(path: Path) {
        runCatching {
            if (!Files.isRegularFile(path)) return
            val file = path.toFile()
            val len = file.length()
            if (len > 0L) {
                RandomAccessFile(file, "rw").use { raf ->
                    raf.seek(0L)
                    val zeros = ByteArray(minOf(len, 65_536L).toInt())
                    var remaining = len
                    while (remaining > 0L) {
                        val chunk = minOf(remaining, zeros.size.toLong()).toInt()
                        raf.write(zeros, 0, chunk)
                        remaining -= chunk
                    }
                    raf.fd.sync()
                }
            }
            Files.deleteIfExists(path)
        }
    }

    private fun secureDeleteDirectoryContents(dir: Path) {
        if (!Files.exists(dir)) return
        runCatching {
            Files.walk(dir)
                .sorted(Comparator.reverseOrder())
                .filter { it != dir }
                .forEach { p ->
                    if (Files.isRegularFile(p)) {
                        secureDeleteFile(p)
                    } else {
                        runCatching { Files.deleteIfExists(p) }
                    }
                }
        }
    }

    companion object {
        internal fun defaultBaseDir(): Path {
            val appData = System.getenv("APPDATA")
                ?.takeIf { it.isNotBlank() }
                ?.let(Paths::get)
            return appData?.resolve("ADA Messenger")?.resolve("desktop")
                ?: Paths.get(System.getProperty("user.home", "."), ".ada-messenger", "desktop")
        }

        fun default(): DesktopIdentityStore = DesktopIdentityStore(defaultBaseDir())
    }
}
