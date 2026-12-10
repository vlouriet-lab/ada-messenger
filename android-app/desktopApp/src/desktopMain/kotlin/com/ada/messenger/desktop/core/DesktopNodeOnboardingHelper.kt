package com.ada.messenger.desktop.core

import com.ada.messenger.desktop.model.DesktopNodeProbeResult
import com.ada.messenger.desktop.model.DesktopNodeRelayBundle
import com.ada.messenger.desktop.model.DesktopTurnBundleConfig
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
import java.util.Base64
import javax.net.ssl.SNIHostName
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

/**
 * Author-Independence Onboarding Helper for Desktop (Stage 5).
 * 100% wire-compatible with Android's `NodeOnboardingHelper` (`ada://node-bundle?data=...`).
 */
object DesktopNodeOnboardingHelper {

    const val BUNDLE_SCHEME_PREFIX = "ada://node-bundle?data="
    private const val PROBE_TIMEOUT_MS = 4_000

    sealed class ParsedNodeInput {
        data class Bundle(val bundle: DesktopNodeRelayBundle) : ParsedNodeInput()
        data class BridgeLine(
            val normalizedLine: String,
            val protocol: String,
            val host: String,
            val port: Int,
            val sniHost: String?,
            val usesTls: Boolean,
        ) : ParsedNodeInput()

        data class DerpRelay(val url: String, val host: String, val port: Int) : ParsedNodeInput()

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

    fun parseSmartInput(rawInput: String): ParsedNodeInput {
        val trimmed = rawInput.trim()
        if (trimmed.isEmpty()) {
            return ParsedNodeInput.Invalid("Вставьте ссылку, строку моста, URL реле/TURN или загрузите QR-код.")
        }
        if (trimmed.startsWith("ada://node-bundle", ignoreCase = true)) {
            val bundle = decodeBundleUri(trimmed)
                ?: return ParsedNodeInput.Invalid("Не удалось расшифровать связку ada://node-bundle.")
            return if (bundle.isEmpty()) ParsedNodeInput.Invalid("Связка узлов пуста.")
            else ParsedNodeInput.Bundle(bundle)
        }
        if (trimmed.startsWith("ada://bridge-manifest", ignoreCase = true)) {
            return ParsedNodeInput.SignedManifest(trimmed, isUrl = false, host = null, port = null)
        }
        if (trimmed.startsWith("{") && trimmed.endsWith("}")) {
            val json = runCatching { JSONObject(trimmed) }.getOrNull()
                ?: return ParsedNodeInput.Invalid("Некорректный JSON.")
            if (json.has("payload_json") || json.has("signature") || json.has("signatures")) {
                return ParsedNodeInput.SignedManifest(trimmed, isUrl = false, host = null, port = null)
            }
            val bundle = decodeBundleJson(json)
            if (bundle != null && !bundle.isEmpty()) return ParsedNodeInput.Bundle(bundle)
            return ParsedNodeInput.Invalid("JSON не распознан ни как манифест, ни как связка узлов ADA.")
        }
        if (trimmed.length == 64 && trimmed.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' }) {
            return ParsedNodeInput.PublisherKey(trimmed.lowercase())
        }
        if (trimmed.startsWith("turn:", ignoreCase = true) || trimmed.startsWith("turns:", ignoreCase = true)) {
            return parseTurnUri(trimmed)
        }
        val withoutBridgePrefix = if (trimmed.startsWith("bridge ", ignoreCase = true)) {
            trimmed.removeRange(0, 7).trim()
        } else {
            trimmed
        }
        val firstToken = withoutBridgePrefix.substringBefore(' ').lowercase()
        if (firstToken in setOf("websocket", "ws", "obfs4", "fronting", "domain_front", "meek")) {
            return parseBridgeLine(withoutBridgePrefix)
        }
        if (trimmed.startsWith("https://", ignoreCase = true)) {
            val uri = runCatching { URI(trimmed) }.getOrNull()
                ?: return ParsedNodeInput.Invalid("Неверный HTTPS URL.")
            val host = uri.host?.trim().orEmpty()
            if (host.isEmpty()) return ParsedNodeInput.Invalid("В URL отсутствует доменное имя.")
            val port = if (uri.port > 0) uri.port else 443
            val pathLower = uri.path.orEmpty().lowercase()
            return if (pathLower.endsWith(".json") || pathLower.contains("manifest")) {
                ParsedNodeInput.SignedManifest(trimmed, isUrl = true, host = host, port = port)
            } else {
                ParsedNodeInput.DerpRelay(trimmed.trimEnd('/'), host = host, port = port)
            }
        }
        return ParsedNodeInput.Invalid(
            "Формат не распознан. Поддерживаются: ada://node-bundle, строки мостов (websocket/obfs4/fronting), https:// DERP-реле, turn:/turns:, манифесты и 64-hex ключи издателей."
        )
    }

    private fun parseBridgeLine(line: String): ParsedNodeInput {
        val parts = line.trim().split(Regex("\\s+")).filter { it.isNotBlank() }
        if (parts.size < 2) return ParsedNodeInput.Invalid("Строка моста должна содержать протокол и адрес host:port.")
        val proto = when (val raw = parts[0].lowercase()) {
            "ws" -> "websocket"
            "domain_front" -> "fronting"
            else -> raw
        }
        val (host, port) = splitHostPort(parts[1], defaultPort = 443)
            ?: return ParsedNodeInput.Invalid("Неверный адрес моста '${parts[1]}'.")
        val params = parts.drop(2).filter { '=' in it }.associate {
            val idx = it.indexOf('=')
            it.substring(0, idx).lowercase() to it.substring(idx + 1)
        }
        val sniHost = params["hostname"] ?: params["front"] ?: params["sni"] ?: host.takeIf { !isIpLiteral(it) }
        val usesTls = proto in setOf("websocket", "fronting", "meek")
        val normalized = (listOf(proto) + parts.drop(1)).joinToString(" ")
        return ParsedNodeInput.BridgeLine(normalized, proto, host, port, sniHost, usesTls)
    }

    private fun parseTurnUri(raw: String): ParsedNodeInput {
        val isTls = raw.startsWith("turns:", ignoreCase = true)
        val scheme = if (isTls) "turns" else "turn"
        val rest = raw.substringAfter(':')
        val (beforeQuery, query) = if ('?' in rest) rest.substringBefore('?') to rest.substringAfter('?') else rest to ""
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
            append(scheme).append(':').append(host).append(':').append(port)
            if (query.isNotBlank()) append('?').append(query)
        }
        return ParsedNodeInput.TurnServer(cleanUrl, user, pass, host, port, isTls)
    }

    fun encodeBundleUri(bundle: DesktopNodeRelayBundle): String {
        val json = JSONObject().apply {
            put("v", bundle.version)
            if (bundle.label.isNotBlank()) put("label", bundle.label.trim())
            if (bundle.bridges.isNotEmpty()) put("bridges", JSONArray().apply { bundle.bridges.forEach(::put) })
            if (bundle.derpRelays.isNotEmpty()) put("derp_relays", JSONArray().apply { bundle.derpRelays.forEach(::put) })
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
        val encoded = Base64.getUrlEncoder().withoutPadding().encodeToString(json.toString().toByteArray(Charsets.UTF_8))
        return BUNDLE_SCHEME_PREFIX + encoded
    }

    fun decodeBundleUri(uriString: String): DesktopNodeRelayBundle? {
        val trimmed = uriString.trim()
        val dataParam = when {
            trimmed.startsWith(BUNDLE_SCHEME_PREFIX, ignoreCase = true) ->
                trimmed.substring(BUNDLE_SCHEME_PREFIX.length).substringBefore('&')
            trimmed.startsWith("ada://node-bundle", ignoreCase = true) ->
                trimmed.substringAfter('?', "").split('&').firstOrNull { it.startsWith("data=") }?.removePrefix("data=") ?: return null
            else -> return null
        }
        if (dataParam.isBlank() || dataParam.length > 32_768) return null
        val bytes = runCatching { Base64.getUrlDecoder().decode(dataParam) }.getOrNull() ?: return null
        val json = runCatching { JSONObject(String(bytes, Charsets.UTF_8)) }.getOrNull() ?: return null
        return decodeBundleJson(json)
    }

    fun decodeBundleJson(json: JSONObject): DesktopNodeRelayBundle? {
        val hasKnown = json.has("bridges") || json.has("derp_relays") || json.has("turn") ||
            json.has("manifest_url") || json.has("manifest_key")
        if (!hasKnown) return null
        val bridges = buildList {
            json.optJSONArray("bridges")?.let { arr ->
                for (i in 0 until arr.length()) arr.optString(i).trim().takeIf { it.isNotEmpty() }?.let(::add)
            }
        }
        val derpRelays = buildList {
            json.optJSONArray("derp_relays")?.let { arr ->
                for (i in 0 until arr.length()) arr.optString(i).trim().takeIf { it.isNotEmpty() }?.let(::add)
            }
        }
        val turn = json.optJSONObject("turn")?.let { t ->
            val url = t.optString("url", "").trim()
            if (url.isNotEmpty()) {
                DesktopTurnBundleConfig(
                    url = url,
                    username = t.optString("username", "").trim(),
                    credential = t.optString("credential", "").trim(),
                )
            } else null
        }
        return DesktopNodeRelayBundle(
            version = json.optInt("v", 1),
            label = json.optString("label", "").trim(),
            bridges = bridges,
            derpRelays = derpRelays,
            useDefaultN0 = if (json.has("use_default_n0") && !json.isNull("use_default_n0")) json.optBoolean("use_default_n0") else null,
            turn = turn,
            manifestUrl = json.optString("manifest_url", "").trim().takeIf { it.isNotEmpty() },
            manifestKeyHex = json.optString("manifest_key", "").trim().lowercase().takeIf { it.isNotEmpty() },
        )
    }

    suspend fun probeEndpoint(host: String, port: Int, useTls: Boolean, sniHost: String? = null): DesktopNodeProbeResult =
        withContext(Dispatchers.IO) {
            val cleanHost = host.trim().trim('[', ']')
            if (cleanHost.isEmpty() || port !in 1..65535) {
                return@withContext DesktopNodeProbeResult(false, 0L, "validate", "Некорректный адрес или порт ($cleanHost:$port).")
            }
            val startNs = System.nanoTime()
            val resolved = try {
                InetAddress.getByName(cleanHost)
            } catch (_: UnknownHostException) {
                return@withContext DesktopNodeProbeResult(
                    false,
                    elapsedMs(startNs),
                    "dns",
                    "DNS-ошибка: домен «$cleanHost» не резолвится (опечатка или блокировка DNS).",
                )
            } catch (e: Exception) {
                return@withContext DesktopNodeProbeResult(false, elapsedMs(startNs), "dns", "Ошибка DNS: ${e.message}")
            }

            val tcpSocket = Socket()
            try {
                tcpSocket.connect(InetSocketAddress(resolved, port), PROBE_TIMEOUT_MS)
                tcpSocket.soTimeout = PROBE_TIMEOUT_MS
                if (!useTls) {
                    val rtt = elapsedMs(startNs)
                    return@withContext DesktopNodeProbeResult(true, rtt, "tcp", "Доступен (TCP $cleanHost:$port · ${rtt} мс)")
                }
                val tlsTarget = sniHost?.takeIf { it.isNotBlank() } ?: cleanHost
                val sslSocket = (SSLSocketFactory.getDefault() as SSLSocketFactory)
                    .createSocket(tcpSocket, tlsTarget, port, true) as SSLSocket
                try {
                    val params = sslSocket.sslParameters
                    if (!isIpLiteral(tlsTarget)) {
                        params.serverNames = listOf(SNIHostName(tlsTarget))
                        params.endpointIdentificationAlgorithm = "HTTPS"
                    }
                    sslSocket.sslParameters = params
                    sslSocket.soTimeout = PROBE_TIMEOUT_MS
                    sslSocket.startHandshake()
                    val rtt = elapsedMs(startNs)
                    val proto = sslSocket.session.protocol ?: "TLS"
                    DesktopNodeProbeResult(true, rtt, "tls", "Доступен ($proto · ${rtt} мс · сертификат валиден)")
                } finally {
                    runCatching { sslSocket.close() }
                }
            } catch (_: SocketTimeoutException) {
                DesktopNodeProbeResult(false, elapsedMs(startNs), "timeout", "Таймаут (4 с): порт $port на $cleanHost не отвечает (DPI или фаервол).")
            } catch (_: ConnectException) {
                DesktopNodeProbeResult(false, elapsedMs(startNs), "tcp_refused", "Соединение отклонено: порт $port на $cleanHost закрыт.")
            } catch (e: SSLHandshakeException) {
                DesktopNodeProbeResult(false, elapsedMs(startNs), "tls", "Ошибка TLS/сертификата: ${e.message ?: "handshake отклонён"}.")
            } catch (e: Exception) {
                DesktopNodeProbeResult(false, elapsedMs(startNs), "error", "Ошибка проверки: ${e.message ?: e.javaClass.simpleName}")
            } finally {
                runCatching { tcpSocket.close() }
            }
        }

    suspend fun probeSmartInput(rawInput: String): DesktopNodeProbeResult = when (val parsed = parseSmartInput(rawInput)) {
        is ParsedNodeInput.BridgeLine -> probeEndpoint(parsed.host, parsed.port, parsed.usesTls, parsed.sniHost)
        is ParsedNodeInput.DerpRelay -> probeEndpoint(parsed.host, parsed.port, true, parsed.host)
        is ParsedNodeInput.TurnServer -> probeEndpoint(parsed.host, parsed.port, parsed.usesTls, parsed.host)
        is ParsedNodeInput.SignedManifest ->
            if (parsed.isUrl && parsed.host != null && parsed.port != null) {
                probeEndpoint(parsed.host, parsed.port, true, parsed.host)
            } else {
                DesktopNodeProbeResult(true, 0L, "local", "Локальный подписанный манифест распознан (подпись проверяется при импорте).")
            }
        is ParsedNodeInput.PublisherKey ->
            DesktopNodeProbeResult(true, 0L, "local", "Ed25519-ключ издателя (64 hex) корректен.")
        is ParsedNodeInput.Bundle -> {
            val firstDerp = parsed.bundle.derpRelays.firstOrNull()?.let { parseSmartInput(it) as? ParsedNodeInput.DerpRelay }
            val firstBridge = parsed.bundle.bridges.firstOrNull()?.let { parseSmartInput(it) as? ParsedNodeInput.BridgeLine }
            when {
                firstDerp != null -> probeEndpoint(firstDerp.host, firstDerp.port, true, firstDerp.host)
                firstBridge != null -> probeEndpoint(firstBridge.host, firstBridge.port, firstBridge.usesTls, firstBridge.sniHost)
                else -> DesktopNodeProbeResult(true, 0L, "bundle", "Связка распознана (элементов: ${parsed.bundle.totalItems}).")
            }
        }
        is ParsedNodeInput.Invalid -> DesktopNodeProbeResult(false, 0L, "parse", parsed.reason)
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
        if (host.contains(':')) return true
        val parts = host.split('.')
        return parts.size == 4 && parts.all { p -> p.toIntOrNull()?.let { it in 0..255 } == true }
    }
}
