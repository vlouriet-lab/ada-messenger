package com.ada.messenger.core

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import java.net.ConnectException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.net.URI
import java.net.UnknownHostException
import javax.net.ssl.SNIHostName
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

/**
 * Author-Independence Onboarding Helper (Stage 5):
 * Unified smart-paste parser, portable `ada://node-bundle?data=...` codec,
 * and live TCP/TLS/DNS reachability probe for user/community-hosted
 * Bridge nodes, DERP relays, TURN servers, and signed Bridge Manifests.
 */
object NodeOnboardingHelper {

    const val BUNDLE_SCHEME_PREFIX = "ada://node-bundle?data="
    private const val PROBE_TIMEOUT_MS = 4_000

    data class TurnBundleConfig(
        val url: String,
        val username: String = "",
        val credential: String = "",
    )

    data class NodeRelayBundle(
        val version: Int = 1,
        val label: String = "",
        val bridges: List<String> = emptyList(),
        val derpRelays: List<String> = emptyList(),
        val useDefaultN0: Boolean? = null,
        val turn: TurnBundleConfig? = null,
        val manifestUrl: String? = null,
        val manifestKeyHex: String? = null,
    ) {
        val totalItems: Int
            get() = bridges.size +
                derpRelays.size +
                (if (turn != null) 1 else 0) +
                (if (!manifestUrl.isNullOrBlank()) 1 else 0) +
                (if (!manifestKeyHex.isNullOrBlank()) 1 else 0)

        fun isEmpty(): Boolean = totalItems == 0
    }

    sealed class ParsedNodeInput {
        data class Bundle(val bundle: NodeRelayBundle) : ParsedNodeInput()
        data class BridgeLine(
            val normalizedLine: String,
            val protocol: String,
            val host: String,
            val port: Int,
            val sniHost: String?,
            val usesTls: Boolean,
        ) : ParsedNodeInput()

        data class DerpRelay(
            val url: String,
            val host: String,
            val port: Int,
        ) : ParsedNodeInput()

        data class TurnServer(
            val url: String,
            val username: String,
            val credential: String,
            val host: String,
            val port: Int,
            val usesTls: Boolean,
        ) : ParsedNodeInput()

        data class SignedManifest(
            val rawInput: String,
            val isUrl: Boolean,
            val host: String?,
            val port: Int?,
        ) : ParsedNodeInput()

        data class PublisherKey(val keyHex: String) : ParsedNodeInput()

        data class Invalid(val reason: String) : ParsedNodeInput()
    }

    data class NodeProbeResult(
        val ok: Boolean,
        val rttMs: Long,
        val stage: String,
        val diagnostic: String,
        val host: String = "",
        val port: Int = 0,
        val tlsVerified: Boolean = false,
    )

    /**
     * Auto-detects the type of a pasted/scanned node configuration string.
     */
    fun parseSmartInput(rawInput: String): ParsedNodeInput {
        val trimmed = rawInput.trim()
        if (trimmed.isEmpty()) {
            return ParsedNodeInput.Invalid("Вставьте ссылку, строку моста, URL реле/TURN или отсканируйте QR-код.")
        }

        // 1. Portable ada://node-bundle?data=... link
        if (trimmed.startsWith("ada://node-bundle", ignoreCase = true)) {
            val bundle = decodeBundleUri(trimmed)
                ?: return ParsedNodeInput.Invalid("Не удалось расшифровать связку ada://node-bundle (повреждён формат).")
            return if (bundle.isEmpty()) {
                ParsedNodeInput.Invalid("Связка узлов пуста.")
            } else {
                ParsedNodeInput.Bundle(bundle)
            }
        }

        // 2. Signed bridge manifest link
        if (trimmed.startsWith("ada://bridge-manifest", ignoreCase = true)) {
            return ParsedNodeInput.SignedManifest(rawInput = trimmed, isUrl = false, host = null, port = null)
        }

        // 3. Raw JSON: either NodeRelayBundle or Signed Bridge Manifest
        if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
            val json = runCatching { JSONObject(trimmed) }.getOrNull()
                ?: return ParsedNodeInput.Invalid("Некорректный JSON.")
            if (json.has("payload_json") || json.has("signature") || json.has("signatures")) {
                return ParsedNodeInput.SignedManifest(rawInput = trimmed, isUrl = false, host = null, port = null)
            }
            val bundle = decodeBundleJson(json)
            if (bundle != null && !bundle.isEmpty()) {
                return ParsedNodeInput.Bundle(bundle)
            }
            return ParsedNodeInput.Invalid("JSON не распознан ни как манифест, ни как связка узлов ADA.")
        }

        // 4. Bare 64-hex Ed25519 publisher public key
        if (trimmed.length == 64 && trimmed.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
            return ParsedNodeInput.PublisherKey(trimmed.lowercase())
        }

        // 5. TURN / TURNS URI (supports optional turns:user:pass@host:5349)
        if (trimmed.startsWith("turn:", ignoreCase = true) || trimmed.startsWith("turns:", ignoreCase = true)) {
            return parseTurnUri(trimmed)
        }

        // 6. Bridge line (with or without leading "bridge " prefix)
        val withoutBridgePrefix = if (trimmed.startsWith("bridge ", ignoreCase = true)) {
            trimmed.removeRange(0, 7).trim()
        } else {
            trimmed
        }
        val firstToken = withoutBridgePrefix.substringBefore(' ').lowercase()
        if (firstToken in setOf("websocket", "ws", "obfs4", "fronting", "domain_front", "meek")) {
            return parseBridgeLine(withoutBridgePrefix)
        }

        // 7. HTTPS URL: manifest.json vs DERP relay
        if (trimmed.startsWith("https://", ignoreCase = true)) {
            val uri = runCatching { URI(trimmed) }.getOrNull()
                ?: return ParsedNodeInput.Invalid("Неверный HTTPS URL.")
            val host = uri.host?.trim().orEmpty()
            if (host.isEmpty()) {
                return ParsedNodeInput.Invalid("В URL отсутствует доменное имя.")
            }
            val port = if (uri.port > 0) uri.port else 443
            val pathLower = uri.path.orEmpty().lowercase()
            return if (pathLower.endsWith(".json") || pathLower.contains("manifest")) {
                ParsedNodeInput.SignedManifest(rawInput = trimmed, isUrl = true, host = host, port = port)
            } else {
                ParsedNodeInput.DerpRelay(url = trimmed.trimEnd('/'), host = host, port = port)
            }
        }

        return ParsedNodeInput.Invalid(
            "Формат не распознан. Поддерживаются: ada://node-bundle, строки мостов (websocket/obfs4/fronting), https:// DERP-реле, turn:/turns:, манифесты и 64-hex ключи издателей."
        )
    }

    private fun parseBridgeLine(line: String): ParsedNodeInput {
        val parts = line.trim().split(Regex("\\s+")).filter { it.isNotBlank() }
        if (parts.size < 2) {
            return ParsedNodeInput.Invalid("Строка моста должна содержать протокол и адрес host:port.")
        }
        val proto = when (val raw = parts[0].lowercase()) {
            "ws" -> "websocket"
            "domain_front" -> "fronting"
            else -> raw
        }
        val addrToken = parts[1]
        val (host, port) = splitHostPort(addrToken, defaultPort = if (proto == "obfs4") 443 else 443)
            ?: return ParsedNodeInput.Invalid("Неверный адрес моста '$addrToken' (ожидается host:port).")
        val params = parts.drop(2)
            .filter { '=' in it }
            .associate {
                val idx = it.indexOf('=')
                it.substring(0, idx).lowercase() to it.substring(idx + 1)
            }
        val sniHost = params["hostname"] ?: params["front"] ?: params["sni"] ?: host.takeIf { !isIpLiteral(it) }
        val usesTls = proto in setOf("websocket", "fronting", "meek")
        val normalized = (listOf(proto) + parts.drop(1)).joinToString(" ")
        return ParsedNodeInput.BridgeLine(
            normalizedLine = normalized,
            protocol = proto,
            host = host,
            port = port,
            sniHost = sniHost,
            usesTls = usesTls,
        )
    }

    private fun parseTurnUri(raw: String): ParsedNodeInput {
        val isTls = raw.startsWith("turns:", ignoreCase = true)
        val scheme = if (isTls) "turns" else "turn"
        val rest = raw.substringAfter(':')
        val (beforeQuery, query) = if ('?' in rest) {
            rest.substringBefore('?') to rest.substringAfter('?')
        } else {
            rest to ""
        }
        var user = ""
        var pass = ""
        val hostPortPart = if ('@' in beforeQuery) {
            val creds = beforeQuery.substringBefore('@')
            if (':' in creds) {
                user = creds.substringBefore(':')
                pass = creds.substringAfter(':')
            } else {
                user = creds
            }
            beforeQuery.substringAfter('@')
        } else {
            beforeQuery
        }
        val (host, port) = splitHostPort(hostPortPart, defaultPort = if (isTls) 5349 else 3478)
            ?: return ParsedNodeInput.Invalid("Неверный TURN URI (ожидается turns:host:5349 или turn:host:3478).")
        val cleanUrl = buildString {
            append(scheme)
            append(':')
            append(host)
            append(':')
            append(port)
            if (query.isNotBlank()) {
                append('?')
                append(query)
            }
        }
        return ParsedNodeInput.TurnServer(
            url = cleanUrl,
            username = user,
            credential = pass,
            host = host,
            port = port,
            usesTls = isTls,
        )
    }

    fun encodeBundleUri(bundle: NodeRelayBundle): String {
        val json = JSONObject().apply {
            put("v", bundle.version)
            if (bundle.label.isNotBlank()) put("label", bundle.label.trim())
            if (bundle.bridges.isNotEmpty()) {
                put("bridges", JSONArray().apply { bundle.bridges.forEach { put(it) } })
            }
            if (bundle.derpRelays.isNotEmpty()) {
                put("derp_relays", JSONArray().apply { bundle.derpRelays.forEach { put(it) } })
            }
            bundle.useDefaultN0?.let { put("use_default_n0", it) }
            bundle.turn?.takeIf { it.url.isNotBlank() }?.let { t ->
                put(
                    "turn",
                    JSONObject().apply {
                        put("url", t.url.trim())
                        if (t.username.isNotBlank()) put("username", t.username.trim())
                        if (t.credential.isNotBlank()) put("credential", t.credential.trim())
                    },
                )
            }
            bundle.manifestUrl?.takeIf { it.isNotBlank() }?.let { put("manifest_url", it.trim()) }
            bundle.manifestKeyHex?.takeIf { it.isNotBlank() }?.let { put("manifest_key", it.trim().lowercase()) }
        }
        val encoded = base64UrlEncode(json.toString().toByteArray(Charsets.UTF_8))
        return BUNDLE_SCHEME_PREFIX + encoded
    }

    fun decodeBundleUri(uriString: String): NodeRelayBundle? {
        val trimmed = uriString.trim()
        val dataParam = when {
            trimmed.startsWith(BUNDLE_SCHEME_PREFIX, ignoreCase = true) ->
                trimmed.substring(BUNDLE_SCHEME_PREFIX.length).substringBefore('&')
            trimmed.startsWith("ada://node-bundle", ignoreCase = true) -> {
                val query = trimmed.substringAfter('?', "")
                query.split('&')
                    .firstOrNull { it.startsWith("data=") }
                    ?.removePrefix("data=")
                    ?: return null
            }
            else -> return null
        }
        if (dataParam.isBlank() || dataParam.length > 32_768) return null
        val bytes = base64UrlDecode(dataParam) ?: return null
        val json = runCatching { JSONObject(String(bytes, Charsets.UTF_8)) }.getOrNull() ?: return null
        return decodeBundleJson(json)
    }

    fun decodeBundleJson(json: JSONObject): NodeRelayBundle? {
        val hasKnownField = json.has("bridges") ||
            json.has("derp_relays") ||
            json.has("turn") ||
            json.has("manifest_url") ||
            json.has("manifest_key")
        if (!hasKnownField) return null

        val bridges = buildList {
            val arr = json.optJSONArray("bridges")
            if (arr != null) {
                for (i in 0 until arr.length()) {
                    arr.optString(i).trim().takeIf { it.isNotEmpty() }?.let(::add)
                }
            }
        }
        val derpRelays = buildList {
            val arr = json.optJSONArray("derp_relays")
            if (arr != null) {
                for (i in 0 until arr.length()) {
                    arr.optString(i).trim().takeIf { it.isNotEmpty() }?.let(::add)
                }
            }
        }
        val turn = json.optJSONObject("turn")?.let { t ->
            val url = t.optString("url", "").trim()
            if (url.isNotEmpty()) {
                TurnBundleConfig(
                    url = url,
                    username = t.optString("username", "").trim(),
                    credential = t.optString("credential", "").trim(),
                )
            } else null
        }
        return NodeRelayBundle(
            version = json.optInt("v", 1),
            label = json.optString("label", "").trim(),
            bridges = bridges,
            derpRelays = derpRelays,
            useDefaultN0 = if (json.has("use_default_n0") && !json.isNull("use_default_n0")) {
                json.optBoolean("use_default_n0")
            } else null,
            turn = turn,
            manifestUrl = json.optString("manifest_url", "").trim().takeIf { it.isNotEmpty() },
            manifestKeyHex = json.optString("manifest_key", "").trim().lowercase().takeIf { it.isNotEmpty() },
        )
    }

    /**
     * Live DNS + TCP + optional TLS reachability probe with RTT measurement and
     * clear Russian diagnostics before saving a node/relay.
     */
    suspend fun probeEndpoint(
        host: String,
        port: Int,
        useTls: Boolean,
        sniHost: String? = null,
    ): NodeProbeResult = withContext(Dispatchers.IO) {
        val cleanHost = host.trim().trim('[', ']')
        if (cleanHost.isEmpty() || port !in 1..65535) {
            return@withContext NodeProbeResult(
                ok = false,
                rttMs = 0L,
                stage = "validate",
                diagnostic = "Некорректный адрес или порт ($cleanHost:$port).",
                host = cleanHost,
                port = port,
            )
        }
        val startNs = System.nanoTime()
        val resolvedAddr = try {
            InetAddress.getByName(cleanHost)
        } catch (_: UnknownHostException) {
            return@withContext NodeProbeResult(
                ok = false,
                rttMs = elapsedMs(startNs),
                stage = "dns",
                diagnostic = "DNS-ошибка: домен «$cleanHost» не резолвится (опечатка или блокировка DNS).",
                host = cleanHost,
                port = port,
            )
        } catch (e: Exception) {
            return@withContext NodeProbeResult(
                ok = false,
                rttMs = elapsedMs(startNs),
                stage = "dns",
                diagnostic = "Ошибка разрешения адреса: ${e.message ?: "unknown"}",
                host = cleanHost,
                port = port,
            )
        }

        val tcpSocket = Socket()
        try {
            tcpSocket.connect(InetSocketAddress(resolvedAddr, port), PROBE_TIMEOUT_MS)
            tcpSocket.soTimeout = PROBE_TIMEOUT_MS
            if (!useTls) {
                val rtt = elapsedMs(startNs)
                return@withContext NodeProbeResult(
                    ok = true,
                    rttMs = rtt,
                    stage = "tcp",
                    diagnostic = "Доступен (TCP $cleanHost:$port · ${rtt} мс)",
                    host = cleanHost,
                    port = port,
                    tlsVerified = false,
                )
            }

            val tlsTarget = (sniHost?.takeIf { it.isNotBlank() } ?: cleanHost)
            val sslFactory = SSLSocketFactory.getDefault() as SSLSocketFactory
            val sslSocket = sslFactory.createSocket(tcpSocket, tlsTarget, port, true) as SSLSocket
            try {
                val sslParams = sslSocket.sslParameters
                if (!isIpLiteral(tlsTarget)) {
                    sslParams.serverNames = listOf(SNIHostName(tlsTarget))
                    sslParams.endpointIdentificationAlgorithm = "HTTPS"
                }
                sslSocket.sslParameters = sslParams
                sslSocket.soTimeout = PROBE_TIMEOUT_MS
                sslSocket.startHandshake()
                val rtt = elapsedMs(startNs)
                val proto = sslSocket.session.protocol ?: "TLS"
                NodeProbeResult(
                    ok = true,
                    rttMs = rtt,
                    stage = "tls",
                    diagnostic = "Доступен ($proto · ${rtt} мс · сертификат валиден)",
                    host = cleanHost,
                    port = port,
                    tlsVerified = true,
                )
            } finally {
                runCatching { sslSocket.close() }
            }
        } catch (_: SocketTimeoutException) {
            NodeProbeResult(
                ok = false,
                rttMs = elapsedMs(startNs),
                stage = "timeout",
                diagnostic = "Таймаут (4 с): порт $port на $cleanHost не отвечает (возможна блокировка DPI или закрытый фаервол).",
                host = cleanHost,
                port = port,
            )
        } catch (_: ConnectException) {
            NodeProbeResult(
                ok = false,
                rttMs = elapsedMs(startNs),
                stage = "tcp_refused",
                diagnostic = "Соединение отклонено: порт $port на $cleanHost закрыт или сервис не запущен.",
                host = cleanHost,
                port = port,
            )
        } catch (e: SSLHandshakeException) {
            NodeProbeResult(
                ok = false,
                rttMs = elapsedMs(startNs),
                stage = "tls",
                diagnostic = "Ошибка TLS/сертификата: ${e.message ?: "handshake отклонён (самоподписанный сертификат или DPI MITM)"}.",
                host = cleanHost,
                port = port,
            )
        } catch (e: Exception) {
            NodeProbeResult(
                ok = false,
                rttMs = elapsedMs(startNs),
                stage = "error",
                diagnostic = "Ошибка проверки: ${e.message ?: e.javaClass.simpleName}",
                host = cleanHost,
                port = port,
            )
        } finally {
            runCatching { tcpSocket.close() }
        }
    }

    suspend fun probeParsedInput(parsed: ParsedNodeInput): NodeProbeResult = when (parsed) {
        is ParsedNodeInput.BridgeLine ->
            probeEndpoint(parsed.host, parsed.port, parsed.usesTls, parsed.sniHost)
        is ParsedNodeInput.DerpRelay ->
            probeEndpoint(parsed.host, parsed.port, useTls = true, sniHost = parsed.host)
        is ParsedNodeInput.TurnServer ->
            probeEndpoint(parsed.host, parsed.port, useTls = parsed.usesTls, sniHost = parsed.host)
        is ParsedNodeInput.SignedManifest -> {
            if (parsed.isUrl && parsed.host != null && parsed.port != null) {
                probeEndpoint(parsed.host, parsed.port, useTls = true, sniHost = parsed.host)
            } else {
                NodeProbeResult(
                    ok = true,
                    rttMs = 0L,
                    stage = "local",
                    diagnostic = "Локальный подписанный манифест распознан (подпись проверяется при импорте).",
                )
            }
        }
        is ParsedNodeInput.PublisherKey -> NodeProbeResult(
            ok = true,
            rttMs = 0L,
            stage = "local",
            diagnostic = "Ed25519-ключ издателя (64 hex) корректен.",
        )
        is ParsedNodeInput.Bundle -> {
            val firstTarget = parsed.derpRelaysFirstTarget(parsed.bundle)
            if (firstTarget != null) {
                probeEndpoint(firstTarget.first, firstTarget.second, firstTarget.third, firstTarget.first)
            } else {
                NodeProbeResult(
                    ok = true,
                    rttMs = 0L,
                    stage = "bundle",
                    diagnostic = "Связка распознана (элементов: ${parsed.bundle.totalItems}). Нажмите «Добавить» для предпросмотра.",
                )
            }
        }
        is ParsedNodeInput.Invalid -> NodeProbeResult(
            ok = false,
            rttMs = 0L,
            stage = "parse",
            diagnostic = parsed.reason,
        )
    }

    private fun ParsedNodeInput.Bundle.derpRelaysFirstTarget(bundle: NodeRelayBundle): Triple<String, Int, Boolean>? {
        bundle.derpRelays.firstOrNull()?.let { relay ->
            val p = parseSmartInput(relay)
            if (p is ParsedNodeInput.DerpRelay) return Triple(p.host, p.port, true)
        }
        bundle.bridges.firstOrNull()?.let { line ->
            val p = parseSmartInput(line)
            if (p is ParsedNodeInput.BridgeLine) return Triple(p.host, p.port, p.usesTls)
        }
        bundle.turn?.url?.let { turnUrl ->
            val p = parseSmartInput(turnUrl)
            if (p is ParsedNodeInput.TurnServer) return Triple(p.host, p.port, p.usesTls)
        }
        return null
    }

    private fun elapsedMs(startNs: Long): Long = ((System.nanoTime() - startNs) / 1_000_000L).coerceAtLeast(1L)

    private fun splitHostPort(input: String, defaultPort: Int): Pair<String, Int>? {
        val trimmed = input.trim()
        if (trimmed.isEmpty()) return null
        return if (trimmed.startsWith("[")) {
            val closeIdx = trimmed.indexOf(']')
            if (closeIdx <= 1) return null
            val host = trimmed.substring(1, closeIdx)
            val rest = trimmed.substring(closeIdx + 1)
            val port = if (rest.startsWith(":")) rest.substring(1).toIntOrNull() ?: return null else defaultPort
            if (port !in 1..65535) null else host to port
        } else {
            val colonIdx = trimmed.lastIndexOf(':')
            if (colonIdx > 0 && trimmed.indexOf(':') == colonIdx) {
                val host = trimmed.substring(0, colonIdx)
                val port = trimmed.substring(colonIdx + 1).toIntOrNull() ?: return null
                if (host.isBlank() || port !in 1..65535) null else host to port
            } else {
                trimmed to defaultPort
            }
        }
    }

    private fun isIpLiteral(host: String): Boolean {
        if (host.contains(':')) return true // IPv6
        val parts = host.split('.')
        return parts.size == 4 && parts.all { p -> p.toIntOrNull()?.let { it in 0..255 } == true }
    }

    // Pure Kotlin RFC 4648 URL-safe Base64 (no padding) so JVM unit tests & all Android APIs share exact behavior.
    private const val B64URL_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"

    internal fun base64UrlEncode(data: ByteArray): String {
        val out = StringBuilder((data.size * 4 + 2) / 3)
        var i = 0
        while (i < data.size) {
            val b0 = data[i].toInt() and 0xFF
            val hasB1 = i + 1 < data.size
            val hasB2 = i + 2 < data.size
            val b1 = if (hasB1) data[i + 1].toInt() and 0xFF else 0
            val b2 = if (hasB2) data[i + 2].toInt() and 0xFF else 0

            out.append(B64URL_ALPHABET[b0 ushr 2])
            out.append(B64URL_ALPHABET[((b0 and 0x03) shl 4) or (b1 ushr 4)])
            if (hasB1) out.append(B64URL_ALPHABET[((b1 and 0x0F) shl 2) or (b2 ushr 6)])
            if (hasB2) out.append(B64URL_ALPHABET[b2 and 0x3F])
            i += 3
        }
        return out.toString()
    }

    internal fun base64UrlDecode(encoded: String): ByteArray? {
        val clean = encoded.trim().trimEnd('=')
        if (clean.isEmpty() || clean.length % 4 == 1) return null
        val out = ByteArray((clean.length * 3) / 4)
        var outIdx = 0
        var i = 0
        while (i < clean.length) {
            val c0 = decodeB64Char(clean[i])
            val c1 = decodeB64Char(clean[i + 1])
            val c2 = if (i + 2 < clean.length) decodeB64Char(clean[i + 2]) else -2
            val c3 = if (i + 3 < clean.length) decodeB64Char(clean[i + 3]) else -2
            if (c0 < 0 || c1 < 0 || c2 == -1 || c3 == -1) return null

            out[outIdx++] = ((c0 shl 2) or (c1 ushr 4)).toByte()
            if (c2 >= 0) {
                out[outIdx++] = (((c1 and 0x0F) shl 4) or (c2 ushr 2)).toByte()
                if (c3 >= 0) {
                    out[outIdx++] = (((c2 and 0x03) shl 6) or c3).toByte()
                }
            }
            i += 4
        }
        return out.copyOf(outIdx)
    }

    private fun decodeB64Char(ch: Char): Int = when (ch) {
        in 'A'..'Z' -> ch - 'A'
        in 'a'..'z' -> ch - 'a' + 26
        in '0'..'9' -> ch - '0' + 52
        '-', '+' -> 62
        '_', '/' -> 63
        else -> -1
    }
}
