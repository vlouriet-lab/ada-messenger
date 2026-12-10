package com.ada.messenger.core

import android.app.Activity
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.os.Process
import android.util.Log
import androidx.work.WorkManager
import com.ada.messenger.service.AdaForegroundService
import java.io.File
import java.io.RandomAccessFile
import java.security.KeyStore
import kotlin.system.exitProcess

private const val TAG = "SecureWipeManager"

/**
 * Single authoritative, blocking wipe routine (Stage 2.2) + reusable secure file deletion (Stage 2.3).
 *
 * Wipe order:
 *  1. Optional in-memory cleanup callback (zero pattern cells, stop MediaPlayer, close AdaCore).
 *  2. Stop `AdaForegroundService` + cancel all `WorkManager` jobs synchronously.
 *  3. Cancel all active notifications (`NotificationManager.cancelAll()`).
 *  4. Crypto-shred ALL Android Keystore aliases owned by this app (including StrongBox/TEE keys
 *     and EncryptedSharedPreferences master keys).
 *  5. Clear and `.commit()` all SharedPreferences files.
 *  6. Zero-overwrite + unlink (`secureDeleteRecursively`) on `filesDir`, `cacheDir`,
 *     `externalCacheDir`, `databases/`, `app_webview/`, `shared_prefs/`, `no_backup/`.
 *  7. `activity?.finishAffinity()` + `Process.killProcess(Process.myPid())` + `exitProcess(0)`.
 */
object SecureWipeManager {

    private val KNOWN_KEYSTORE_ALIASES = listOf(
        "ada_bg_unlock_v1",
        "ada_bio_key_v1",
        "ada_protocol_anchor_ks_v2",
        "ada_attachment_cache_ks_v1",
        "_androidx_security_master_key_",
    )

    private val KNOWN_PREFS_NAMES = listOf(
        "ada_app_lock_v2",
        "ada_bg_cells_v1",
        "ada_theme",
        "ada_turn_prefs",
        "ada_identity",
        "ada_notif_worker_prefs",
        "ada_contact_aliases",
        "ada_mesh_prefs",
        "ada_profile_prefs",
        "ada_battery_opt_prefs",
    )

    /**
     * Overwrite a regular file with zeros (bounded by file size), fsync, and unlink.
     * Safe to call on non-existent files or directories (no-op for directories).
     */
    fun secureDelete(file: File): Boolean {
        if (!file.exists()) return true
        if (file.isDirectory) return secureDeleteRecursively(file)
        runCatching {
            val len = file.length()
            if (len > 0L && file.canWrite()) {
                RandomAccessFile(file, "rw").use { raf ->
                    raf.seek(0L)
                    val zeros = ByteArray(65_536)
                    var remaining = len
                    while (remaining > 0L) {
                        val chunk = minOf(remaining, zeros.size.toLong()).toInt()
                        raf.write(zeros, 0, chunk)
                        remaining -= chunk
                    }
                    raf.fd.sync()
                }
            }
        }.onFailure {
            Log.w(TAG, "secureDelete overwrite failed: ${it.message}")
        }
        return file.delete()
    }

    /**
     * Recursively zero-overwrite and delete every regular file under [root],
     * then remove directories bottom-up.
     */
    fun secureDeleteRecursively(root: File, keepRootDir: Boolean = false): Boolean {
        if (!root.exists()) return true
        if (root.isFile) return secureDelete(root)
        var allOk = true
        root.listFiles()?.forEach { child ->
            val ok = if (child.isDirectory) {
                secureDeleteRecursively(child, keepRootDir = false)
            } else {
                secureDelete(child)
            }
            if (!ok) allOk = false
        }
        return if (keepRootDir) allOk else (root.delete() && allOk)
    }

    /** Crypto-shred all Android Keystore aliases accessible to this application. */
    fun cryptoShredKeystore() {
        runCatching {
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            val toDelete = LinkedHashSet<String>(KNOWN_KEYSTORE_ALIASES)
            runCatching {
                val aliases = ks.aliases()
                while (aliases.hasMoreElements()) {
                    toDelete.add(aliases.nextElement())
                }
            }
            for (alias in toDelete) {
                runCatching {
                    if (ks.containsAlias(alias)) {
                        ks.deleteEntry(alias)
                    }
                }
            }
        }.onFailure {
            Log.w(TAG, "cryptoShredKeystore encountered error: ${it.message}")
        }
    }

    /**
     * Execute full irreversible local wipe and terminate the process.
     * MUST be invoked off the main thread (or from `onCreate` before UI startup) because
     * it performs blocking I/O and `commit()` before killing the process.
     */
    fun wipeEverythingAndExit(
        context: Context,
        activity: Activity? = null,
        beforeFilesystemWipe: (() -> Unit)? = null,
    ): Nothing {
        val appContext = context.applicationContext
        Log.w(TAG, "Executing full SecureWipe")

        // 1. In-memory / core shutdown callback
        runCatching { beforeFilesystemWipe?.invoke() }

        // 2. Stop foreground service & cancel all WorkManager tasks
        runCatching {
            appContext.stopService(Intent(appContext, AdaForegroundService::class.java))
        }
        runCatching {
            WorkManager.getInstance(appContext).cancelAllWork().result.get()
        }

        // 3. Cancel all notifications
        runCatching {
            val nm = appContext.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            nm?.cancelAll()
        }

        // 4. Crypto-shred all Android Keystore aliases FIRST (immediately renders all wrapped keys useless)
        cryptoShredKeystore()

        // 5. Clear all SharedPreferences synchronously (.commit())
        val dataRoot = File(appContext.applicationInfo.dataDir)
        val prefsDir = File(dataRoot, "shared_prefs")
        val prefNames = LinkedHashSet<String>(KNOWN_PREFS_NAMES)
        prefsDir.listFiles()?.forEach { f ->
            if (f.isFile && f.name.endsWith(".xml")) {
                prefNames.add(f.name.removeSuffix(".xml"))
            }
        }
        for (name in prefNames) {
            runCatching {
                appContext.getSharedPreferences(name, Context.MODE_PRIVATE)
                    .edit()
                    .clear()
                    .commit()
            }
        }

        // 6. Securely wipe app directories (files, caches incl. voice/video/Coil, DBs, webview, prefs)
        val dirsToWipe = listOfNotNull(
            appContext.filesDir,
            appContext.cacheDir,
            appContext.externalCacheDir,
            File(dataRoot, "databases"),
            File(dataRoot, "app_webview"),
            File(dataRoot, "shared_prefs"),
            File(dataRoot, "no_backup"),
        )
        for (dir in dirsToWipe) {
            runCatching {
                val keepDir = dir == appContext.filesDir || dir == appContext.cacheDir
                secureDeleteRecursively(dir, keepRootDir = keepDir)
            }
        }

        // 7. Terminate UI and process cleanly so no decrypted objects remain in RAM
        runCatching { activity?.finishAffinity() }
        Process.killProcess(Process.myPid())
        exitProcess(0)
    }
}
