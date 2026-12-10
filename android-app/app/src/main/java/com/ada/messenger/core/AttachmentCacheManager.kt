package com.ada.messenger.core

import android.content.Context
import android.util.Log
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.File
import java.util.concurrent.TimeUnit

private const val TAG = "AttachmentCacheManager"

object AttachmentCacheManager {

    suspend fun cleanupOldAndOversized(context: Context) = withContext(Dispatchers.IO) {
        try {
            val appLock = AppLockManager(context.applicationContext)
            val maxCacheBytes = appLock.cacheSizeMb.toLong().coerceAtLeast(50L) * 1024L * 1024L
            val maxAgeMs = TimeUnit.DAYS.toMillis(appLock.attachmentAgeDays.toLong().coerceAtLeast(1L))
            val now = System.currentTimeMillis()

            // Stage 2.3: Securely delete any orphaned voice_*.ogg / vidnote_*.mp4 temp recordings > 1 hour old
            context.cacheDir.listFiles()?.forEach { f ->
                if (f.isFile && (f.name.startsWith("voice_") || f.name.startsWith("vidnote_"))) {
                    if (now - f.lastModified() > TimeUnit.HOURS.toMillis(1)) {
                        SecureWipeManager.secureDelete(f)
                    }
                }
            }

            val attachmentsDir = File(context.cacheDir, "attachments")
            if (!attachmentsDir.exists() || !attachmentsDir.isDirectory) return@withContext

            var totalSize = 0L
            val filesList = mutableListOf<File>()

            attachmentsDir.walkTopDown().filter { it.isFile }.forEach { file ->
                val age = now - file.lastModified()
                if (age > maxAgeMs) {
                    SecureWipeManager.secureDelete(file)
                } else {
                    filesList.add(file)
                    totalSize += file.length()
                }
            }

            attachmentsDir.walkBottomUp().filter { it.isDirectory && it != attachmentsDir }.forEach { dir ->
                if (dir.listFiles()?.isEmpty() == true) {
                    dir.delete()
                }
            }

            if (totalSize > maxCacheBytes) {
                val targetSize = (maxCacheBytes * 4L) / 5L
                filesList.sortBy { it.lastModified() }
                for (file in filesList) {
                    if (totalSize <= targetSize) break
                    val len = file.length()
                    if (SecureWipeManager.secureDelete(file)) {
                        totalSize -= len
                    }
                }
            }
        } catch (e: Exception) {
            Log.w(TAG, "Error cleaning up attachment cache: ${e.message}")
        }
    }
}
