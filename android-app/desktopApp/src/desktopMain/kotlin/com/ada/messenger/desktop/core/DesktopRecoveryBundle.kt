package com.ada.messenger.desktop.core

import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.nio.file.Files
import java.nio.file.Path
import java.security.SecureRandom
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import javax.crypto.Cipher
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.PBEKeySpec
import javax.crypto.spec.SecretKeySpec

/**
 * Password-encrypted Recovery Bundle (`ADAREC01`) exporter for Windows Desktop (Stage 2.3).
 *
 * Wire format is 100% compatible with Android `IdentityManager.kt`:
 * `[ MAGIC("ADAREC01", 8) | SALT(16) | IV(12) | AES-256-GCM(ZIP, AAD = MAGIC || SALT) ]`
 * Key derivation: PBKDF2-HMAC-SHA256, 600,000 iterations, 256-bit key.
 */
internal object DesktopRecoveryBundle {
    private val RECOVERY_MAGIC = "ADAREC01".toByteArray(Charsets.US_ASCII)
    private const val RECOVERY_BUNDLE_VERSION = 2
    private const val RECOVERY_PBKDF2_ITERS = 600_000
    private const val RECOVERY_MANIFEST_FILE = "manifest.json"
    private const val RECOVERY_SALT_FILE = "ada_identity.salt"
    private const val RECOVERY_STATE_PREFIX = "state/"
    private val STATE_FILES = listOf("keys.db", "messages.db")

    /**
     * Export encrypted recovery bundle to [destinationPath].
     * Caller MUST execute `core.checkpointDatabases()` (`PRAGMA wal_checkpoint(TRUNCATE)`)
     * before calling this function so WAL journals are cleanly flushed.
     */
    fun exportEncryptedBundle(
        coreDataDir: Path,
        peerId: String,
        displayName: String,
        password: String,
        destinationPath: Path,
    ) {
        require(password.length >= 8) { "Пароль резервной копии должен быть не короче 8 символов." }
        val saltPath = coreDataDir.resolve(RECOVERY_SALT_FILE)
        require(Files.isRegularFile(saltPath)) { "Файл соли профиля ($RECOVERY_SALT_FILE) не найден." }
        val saltBytes = Files.readAllBytes(saltPath)
        require(saltBytes.size == 32) { "Некорректная длина файла соли профиля." }

        val stateEntries = linkedMapOf<String, ByteArray>()
        val stateNames = mutableListOf<String>()
        for (rel in STATE_FILES) {
            val file = coreDataDir.resolve(rel)
            if (Files.isRegularFile(file)) {
                stateEntries[rel] = Files.readAllBytes(file)
                stateNames += rel
            }
        }

        val manifest = JSONObject().apply {
            put("version", RECOVERY_BUNDLE_VERSION)
            put("peer_id", peerId)
            put("display_name", displayName)
            put("avatar_index", 0)
            put("exported_at_ms", System.currentTimeMillis())
            put("requires_original_pattern", true)
            put("includes_local_state", stateEntries.isNotEmpty())
            put("state_entries", JSONArray(stateNames))
        }

        val zipOut = ByteArrayOutputStream()
        ZipOutputStream(zipOut).use { zip ->
            writeZipEntry(zip, RECOVERY_MANIFEST_FILE, manifest.toString().toByteArray(Charsets.UTF_8))
            writeZipEntry(zip, RECOVERY_SALT_FILE, saltBytes)
            stateEntries.forEach { (rel, bytes) ->
                writeZipEntry(zip, RECOVERY_STATE_PREFIX + rel, bytes)
            }
        }

        val passwordChars = password.toCharArray()
        val encrypted = try {
            encryptPayload(zipOut.toByteArray(), passwordChars)
        } finally {
            passwordChars.fill('\u0000')
        }

        destinationPath.parent?.let { Files.createDirectories(it) }
        Files.write(destinationPath, encrypted)
    }

    private fun writeZipEntry(zip: ZipOutputStream, name: String, data: ByteArray) {
        zip.putNextEntry(ZipEntry(name))
        zip.write(data)
        zip.closeEntry()
    }

    private fun encryptPayload(plaintext: ByteArray, password: CharArray): ByteArray {
        val rng = SecureRandom()
        val salt = ByteArray(16).also(rng::nextBytes)
        val iv = ByteArray(12).also(rng::nextBytes)
        val spec = PBEKeySpec(password, salt, RECOVERY_PBKDF2_ITERS, 256)
        val keyBytes = try {
            SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256").generateSecret(spec).encoded
        } finally {
            spec.clearPassword()
        }
        return try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(keyBytes, "AES"), GCMParameterSpec(128, iv))
            cipher.updateAAD(RECOVERY_MAGIC + salt)
            val ct = cipher.doFinal(plaintext)
            ByteArrayOutputStream(RECOVERY_MAGIC.size + salt.size + iv.size + ct.size).apply {
                write(RECOVERY_MAGIC)
                write(salt)
                write(iv)
                write(ct)
            }.toByteArray()
        } finally {
            keyBytes.fill(0)
        }
    }
}
