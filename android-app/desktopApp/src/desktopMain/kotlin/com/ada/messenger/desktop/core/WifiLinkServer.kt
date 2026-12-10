package com.ada.messenger.desktop.core

import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.security.SecureRandom

/**
 * Minimal single-use HTTP server that listens for a POST from the Android app.
 *
 * Flow:
 * 1. Desktop calls [start]. Server binds a random port and returns its URL.
 * 2. Android scans the QR code containing [linkUrl], encrypts the device snapshot
 *    to the QR public key, and POSTs the encrypted payload.
 * 3. Server validates the one-time token, decrypts the payload, calls
 *    [onSnapshotReceived], then shuts itself down.
 *
 * Security model:
 * - 32-byte random token embedded in the URL prevents accidental connections.
 * - The snapshot body is encrypted with ephemeral P-256 ECDH + HKDF + AES-GCM,
 *   so a passive LAN observer cannot read identity or ratchet material.
 * - The QR code is only visible on the user's screen, so only a device that
 *   physically scanned the code can supply the correct token.
 * - Connections are only accepted on local (site-local / link-local) addresses.
 */
class WifiLinkServer(
    private val onSnapshotReceived: (snapshotJson: String) -> Unit,
    private val onError: (message: String) -> Unit = {},
    /**
     * Called just before the HTTP 200 response is sent.  Should return the TCP
     * port of the [SyncReceiveServer] that is ready to accept sync-push payloads
     * from the phone, or 0 if no sync server is running.
     */
    private val syncPortProvider: () -> Int = { 0 },
) {
    private var serverSocket: ServerSocket? = null

    /** Full URL to display as QR.  Only valid after [start] returns. */
    var linkUrl: String = ""
        private set

    private val token: String = buildToken()
    private val encryptionKeyPair: WifiLinkServerKeyPair = WifiLinkCrypto.generateServerKeyPair()

    /**
     * Start accepting.  Binds a random OS-assigned port and spawns a daemon
     * thread.  The thread exits after the first successful snapshot is received
     * or [stop] is called.
     */
    fun start() {
        val localAddress = getLocalBindAddress()
        val ss = ServerSocket(0, 1, localAddress)
        serverSocket = ss
        val localIp = localAddress.hostAddress ?: "127.0.0.1"
        linkUrl = "http://$localIp:${ss.localPort}/link?token=$token&v=2&pk=${encryptionKeyPair.publicKeyB64}"

        val thread = Thread({ acceptLoop(ss) }, "wifi-link-server")
        thread.isDaemon = true
        thread.start()
    }

    /** Stop the server (safe to call multiple times or before [start]). */
    fun stop() {
        try {
            serverSocket?.close()
        } catch (_: Exception) {
        }
        serverSocket = null
    }

    // ── internals ──────────────────────────────────────────────────────────

    private fun acceptLoop(ss: ServerSocket) {
        try {
            ss.use { server ->
                while (!server.isClosed) {
                    val client: Socket = try {
                        server.accept()
                    } catch (_: SocketException) {
                        break // closed by stop()
                    }
                    if (handleClient(client)) {
                        // One-shot: stop accepting after the first valid payload.
                        break
                    }
                }
            }
        } catch (e: Exception) {
            onError("WifiLinkServer loop error: ${e.message}")
        } finally {
            stop()
        }
    }

    private fun handleClient(client: Socket): Boolean {
        client.use { sock ->
            sock.soTimeout = 20_000 // 20 s read timeout
            try {
                if (!isAllowedRemote(sock.inetAddress)) {
                    writeResponse(sock, 403, "Forbidden")
                    return false
                }

                val input = BufferedInputStream(sock.getInputStream())

                // Read request line (ASCII)
                val requestLine = readAsciiLine(input) ?: return false
                // Only accept POST /link
                if (!requestLine.startsWith("POST ")) {
                    writeResponse(sock, 405, "Method Not Allowed")
                    return false
                }
                val path = requestLine.split(" ").getOrNull(1) ?: ""
                val queryToken = extractQueryParam(path, "token")
                if (queryToken == null || !java.security.MessageDigest.isEqual(
                        queryToken.toByteArray(Charsets.UTF_8),
                        token.toByteArray(Charsets.UTF_8),
                    )
                ) {
                    writeResponse(sock, 403, "Forbidden")
                    return false
                }

                // Read headers to find Content-Length
                val headers = mutableMapOf<String, String>()
                while (true) {
                    val line = readAsciiLine(input) ?: break
                    if (line.isEmpty()) break
                    val colonIdx = line.indexOf(':')
                    if (colonIdx > 0) {
                        headers[line.substring(0, colonIdx).trim().lowercase()] =
                            line.substring(colonIdx + 1).trim()
                    }
                }
                val contentLength = headers["content-length"]?.toIntOrNull() ?: 0

                if (contentLength <= 0 || contentLength > MAX_BODY_BYTES) {
                    writeResponse(sock, 400, "Bad Request")
                    return false
                }

                // Read body by exact byte count (prevents UTF-8 multibyte char truncations/hangs)
                val bodyBytes = ByteArray(contentLength)
                var totalRead = 0
                while (totalRead < contentLength) {
                    val n = input.read(bodyBytes, totalRead, contentLength - totalRead)
                    if (n == -1) break
                    totalRead += n
                }
                if (totalRead != contentLength) {
                    writeResponse(sock, 400, "Bad Request")
                    return false
                }
                val body = String(bodyBytes, Charsets.UTF_8)

                if (body.isBlank()) {
                    writeResponse(sock, 400, "Bad Request")
                    return false
                }

                val pairingSession = try {
                    WifiLinkCrypto.decryptSnapshotWithSession(
                        payloadJson = body,
                        privateKey = encryptionKeyPair.keyPair.private,
                        expectedToken = token,
                        serverPublicKeyB64 = encryptionKeyPair.publicKeyB64,
                    )
                } catch (e: Exception) {
                    onError("WifiLinkServer rejected encrypted payload: ${e.message}")
                    writeResponse(sock, 400, "Bad Request")
                    return false
                }

                // Stage 2.4: Authenticate & encrypt `sync_port` inside the pairing v2 AEAD channel
                val (snapshotJson, encryptedResponse) = pairingSession.use { session ->
                    val plainResp = """{"ok":true,"sync_port":${syncPortProvider()}}"""
                    session.snapshotJson to session.encryptResponse(plainResp)
                }

                writeResponse(sock, 200, "OK", jsonBody = encryptedResponse)
                onSnapshotReceived(snapshotJson)
                return true
            } catch (e: Exception) {
                onError("WifiLinkServer client error: ${e.message}")
            }
        }
        return false
    }

    private fun writeResponse(sock: Socket, code: Int, status: String, jsonBody: String? = null) {
        try {
            val bodyStr = if (code == 200 && jsonBody != null) jsonBody else status
            val bodyBytes = bodyStr.toByteArray(Charsets.UTF_8)
            val contentType = if (code == 200 && jsonBody != null) "application/json" else "text/plain"
            val response = buildString {
                append("HTTP/1.1 $code $status\r\n")
                append("Content-Type: $contentType; charset=utf-8\r\n")
                append("Cache-Control: no-store\r\n")
                append("Content-Length: ${bodyBytes.size}\r\n")
                append("Connection: close\r\n")
                append("\r\n")
            }
            val out = sock.getOutputStream()
            out.write(response.toByteArray(Charsets.US_ASCII))
            out.write(bodyBytes)
            out.flush()
        } catch (_: Exception) {
        }
    }

    // ── helpers ────────────────────────────────────────────────────────────

    private fun extractQueryParam(path: String, name: String): String? {
        val query = path.substringAfter('?', "")
        return query.split('&').firstOrNull { it.startsWith("$name=") }
            ?.substringAfter('=')
    }

    companion object {
        private const val MAX_BODY_BYTES = 5 * 1024 * 1024
        private val VIRTUAL_ADAPTER_REGEX = Regex("(?i)vethernet|virtualbox|vmware|docker|vbox|tailscale|zerotier|wsl")

        fun buildToken(): String {
            val bytes = ByteArray(32).also { SecureRandom().nextBytes(it) }
            return bytes.joinToString("") { "%02x".format(it) }
        }

        fun isAllowedRemote(address: InetAddress): Boolean =
            address.isSiteLocalAddress || address.isLinkLocalAddress || address.isLoopbackAddress

        /** Read an ASCII line from an InputStream byte-by-byte up to \r\n or \n. */
        fun readAsciiLine(input: InputStream): String? {
            val out = ByteArrayOutputStream()
            while (true) {
                val b = input.read()
                if (b == -1) {
                    return if (out.size() == 0) null else out.toString(Charsets.US_ASCII.name())
                }
                if (b == '\n'.code) {
                    val bytes = out.toByteArray()
                    val len = if (bytes.isNotEmpty() && bytes.last() == '\r'.code.toByte()) bytes.size - 1 else bytes.size
                    return String(bytes, 0, len, Charsets.US_ASCII)
                }
                out.write(b)
                if (out.size() > 8192) {
                    throw java.io.IOException("HTTP header line exceeded maximum length (8KB)")
                }
            }
        }

        /**
         * Return the first physical/non-virtual site-local IPv4 address,
         * avoiding WSL/Hyper-V/VirtualBox host-only adapters that phones cannot reach.
         */
        fun getLocalBindAddress(): InetAddress {
            try {
                val interfaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                val candidateAddrs = mutableListOf<InetAddress>()
                val fallbackAddrs = mutableListOf<InetAddress>()

                for (iface in interfaces) {
                    if (!iface.isUp || iface.isLoopback || iface.isVirtual) continue
                    val isVirtualName = VIRTUAL_ADAPTER_REGEX.containsMatchIn(iface.name) ||
                            VIRTUAL_ADAPTER_REGEX.containsMatchIn(iface.displayName)

                    for (addr in iface.inetAddresses.asSequence()) {
                        if (addr.isLoopbackAddress || addr !is java.net.Inet4Address || !addr.isSiteLocalAddress) continue
                        val host = addr.hostAddress ?: continue
                        if (host.startsWith("192.168.56.")) continue

                        if (isVirtualName) {
                            fallbackAddrs.add(addr)
                        } else {
                            candidateAddrs.add(addr)
                        }
                    }
                }
                if (candidateAddrs.isNotEmpty()) {
                    return candidateAddrs.first()
                }
                if (fallbackAddrs.isNotEmpty()) {
                    return fallbackAddrs.first()
                }
            } catch (_: Exception) {
            }
            return InetAddress.getByName("127.0.0.1")
        }
    }
}
