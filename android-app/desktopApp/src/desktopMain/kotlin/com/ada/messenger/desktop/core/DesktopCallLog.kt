package com.ada.messenger.desktop.core

import java.io.RandomAccessFile
import java.nio.file.Files
import java.nio.file.Path
import java.nio.file.StandardOpenOption
import java.time.Instant

/**
 * Unified desktop log writer (Stage 2.3):
 * - Writes to `ada-desktop.log` (matching `DesktopSessionController.logFilePath`).
 * - Enforces a strict 2 MiB size cap with 1 rotated backup (`ada-desktop.log.1`).
 * - Redacts long tokens / hex keys / bearer secrets before writing.
 * - Supports full secure wipe on `createNewUser()` / Kill PIN.
 */
internal object DesktopCallLog {
    private val lock = Any()
    private var logFile: Path? = null
    private const val MAX_LOG_BYTES = 2L * 1024 * 1024 // 2 MiB
    private val SECRET_TOKEN_RE = Regex("""(?i)(token|pk|authorization|bearer|key)[=:\s]+[A-Za-z0-9_\-+/=]{16,}""")
    private val IPV4_RE = Regex("""\b(?:\d{1,3}\.){3}\d{1,3}\b""")

    fun configure(coreDataDir: Path) {
        synchronized(lock) {
            runCatching { Files.createDirectories(coreDataDir) }
            // Remove legacy mismatched filename if present
            runCatching { Files.deleteIfExists(coreDataDir.resolve("ada-desktop-ui.log")) }
            val resolved = coreDataDir.resolve("ada-desktop.log")
            if (logFile == resolved) {
                return
            }
            logFile = resolved
            rotateIfOversizedLocked(resolved)
            appendLocked("INFO", "desktop log initialized")
        }
    }

    fun info(message: String) {
        append("INFO", message)
    }

    fun debug(message: String) {
        // Stage 2.3: drop noisy debug logs from persisted log files unless explicitly enabled
        if (System.getProperty("ada.desktop.debugLog") == "true") {
            append("DEBUG", message)
        }
    }

    fun warn(message: String, error: Throwable? = null) {
        val body = if (error == null) {
            message
        } else {
            buildString {
                append(message)
                append(" :: ")
                append(error.javaClass.simpleName)
                error.message?.takeIf { it.isNotBlank() }?.let {
                    append(": ")
                    append(it)
                }
            }
        }
        append("WARN", body)
    }

    /** Securely zero-overwrite and delete all desktop log files. */
    fun wipeLogs(coreDataDir: Path) {
        synchronized(lock) {
            logFile = null
            listOf(
                coreDataDir.resolve("ada-desktop.log"),
                coreDataDir.resolve("ada-desktop.log.1"),
                coreDataDir.resolve("ada-desktop-ui.log"),
                coreDataDir.resolve("ada.log"),
            ).forEach { p ->
                runCatching {
                    if (Files.isRegularFile(p)) {
                        val f = p.toFile()
                        val len = f.length()
                        if (len > 0L) {
                            RandomAccessFile(f, "rw").use { raf ->
                                raf.seek(0L)
                                val zeros = ByteArray(minOf(len, 65_536L).toInt())
                                var rem = len
                                while (rem > 0L) {
                                    val chunk = minOf(rem, zeros.size.toLong()).toInt()
                                    raf.write(zeros, 0, chunk)
                                    rem -= chunk
                                }
                                raf.fd.sync()
                            }
                        }
                        Files.deleteIfExists(p)
                    }
                }
            }
        }
    }

    private fun sanitize(raw: String): String {
        val maskedTokens = SECRET_TOKEN_RE.replace(raw) { m -> "${m.groupValues[1]}=[REDACTED]" }
        return IPV4_RE.replace(maskedTokens, "[IP]")
    }

    private fun append(level: String, message: String) {
        synchronized(lock) {
            appendLocked(level, message)
        }
    }

    private fun rotateIfOversizedLocked(path: Path) {
        runCatching {
            if (Files.isRegularFile(path) && Files.size(path) > MAX_LOG_BYTES) {
                val rotated = path.resolveSibling("${path.fileName}.1")
                Files.deleteIfExists(rotated)
                Files.move(path, rotated)
            }
        }
    }

    private fun appendLocked(level: String, message: String) {
        val path = logFile ?: return
        rotateIfOversizedLocked(path)
        val line = buildString {
            append(Instant.now())
            append(' ')
            append('[')
            append(level)
            append("] ")
            append(sanitize(message.trimEnd()))
            append('\n')
        }
        runCatching {
            Files.writeString(
                path,
                line,
                StandardOpenOption.CREATE,
                StandardOpenOption.WRITE,
                StandardOpenOption.APPEND,
            )
        }
    }
}
