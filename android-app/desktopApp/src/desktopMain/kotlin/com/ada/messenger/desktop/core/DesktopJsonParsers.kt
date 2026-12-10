package com.ada.messenger.desktop.core

import com.ada.messenger.desktop.model.DesktopBridgeCapabilities
import com.ada.messenger.desktop.model.DesktopBridgeNode
import com.ada.messenger.desktop.model.DesktopBridgeStatus
import com.ada.messenger.desktop.model.DesktopCallAvailability
import com.ada.messenger.desktop.model.DesktopActiveCall
import com.ada.messenger.desktop.model.DesktopChatMessage
import com.ada.messenger.desktop.model.DesktopCallLogEntry
import com.ada.messenger.desktop.model.DesktopContactSecurityInfo
import com.ada.messenger.desktop.model.DesktopConversationItem
import com.ada.messenger.desktop.model.DesktopGroupInfo
import com.ada.messenger.desktop.model.DesktopGroupMember
import com.ada.messenger.desktop.model.DesktopIncomingCall
import com.ada.messenger.desktop.model.DesktopPendingKeyChange
import org.json.JSONArray
import org.json.JSONObject

internal fun parseConversations(json: String): List<DesktopConversationItem> =
    runCatching {
        val arr = JSONArray(json)
        (0 until arr.length()).map { index ->
            val item = arr.getJSONObject(index)
            DesktopConversationItem(
                id = item.getString("id"),
                displayName = item.optString("display_name", item.getString("id")),
                lastMessage = item.optString("last_message", ""),
                lastActivityMs = item.optLong("last_activity_ms", 0L),
                unreadCount = item.optInt("unread_count", 0),
            )
        }
    }.getOrDefault(emptyList())

internal fun parseMessages(json: String): List<DesktopChatMessage> =
    runCatching {
        val arr = JSONArray(json)
        (0 until arr.length()).mapNotNull { index ->
            val item = arr.getJSONObject(index)
            val kind = item.optString("kind", "text")
            if (
                kind == "file_chunk" ||
                kind == "chunk_request" ||
                kind == "group_join_accept" ||
                kind == "delete_request"
            ) {
                return@mapNotNull null
            }

            val renderedText = when (kind) {
                "call" -> if (item.optBoolean("is_mine", false)) "Исходящий звонок" else "Входящий звонок"
                "group_call" -> if (item.optBoolean("has_video", false)) "Групповой видеозвонок" else "Групповой звонок"
                "file" -> "Файл: " + item.optString("text", "")
                "blob_ref" -> "Файл: " + item.optString("text", "")
                "group_invite" -> "Приглашение в группу: " + item.optString("text", "")
                else -> item.optString("text", "")
            }

            val reactionsMap = buildMap<String, Int> {
                val rObj = item.optJSONObject("reactions")
                if (rObj != null) {
                    val keys = rObj.keys()
                    while (keys.hasNext()) {
                        val emoji = keys.next()
                        val count = rObj.optInt(emoji, 0)
                        if (count > 0) put(emoji, count)
                    }
                }
            }
            val myReactionsSet = buildSet<String> {
                val arrMine = item.optJSONArray("my_reactions")
                if (arrMine != null) {
                    for (i in 0 until arrMine.length()) {
                        arrMine.optString(i).takeIf { it.isNotBlank() }?.let(::add)
                    }
                }
            }
            DesktopChatMessage(
                id = item.getString("id"),
                sender = item.optString("sender", ""),
                senderName = item.optString("sender_name", ""),
                text = renderedText,
                timestampMs = item.optLong("timestamp_ms", 0L),
                isMine = item.optBoolean("is_mine", false),
                status = item.optString("status", "sent"),
                kind = kind,
                mimeType = item.optString("mime_type", ""),
                fileId = item.optString("file_id", ""),
                fileSize = item.optLong("file_size", 0L),
                replyToId = if (item.isNull("reply_to_id")) null else item.optString("reply_to_id", "").ifBlank { null },
                replyToText = if (item.isNull("reply_to_text")) null else item.optString("reply_to_text", "").ifBlank { null },
                reactions = reactionsMap,
                myReactions = myReactionsSet,
                isEdited = item.optBoolean("is_edited", false),
            )
        }
    }.getOrDefault(emptyList())

internal fun parseGroupInfo(
    json: String,
    aliases: Map<String, String> = emptyMap(),
): DesktopGroupInfo? = runCatching {
    val obj = JSONObject(json)
    val id = obj.optString("id", "").trim()
    if (id.isEmpty()) return@runCatching null
    val membersArr = obj.optJSONArray("members") ?: JSONArray()
    val members = (0 until membersArr.length()).mapNotNull { i ->
        val m = membersArr.optJSONObject(i) ?: return@mapNotNull null
        val peerId = m.optString("peer_id", "").trim()
        if (peerId.isEmpty()) return@mapNotNull null
        val fallbackName = m.optString("display_name", "").ifBlank { peerId.take(10) + "…" }
        DesktopGroupMember(
            peerId = peerId,
            displayName = aliases[peerId]?.takeIf { it.isNotBlank() } ?: fallbackName,
            role = m.optString("role", "Member"),
        )
    }
    DesktopGroupInfo(
        id = id,
        name = obj.optString("name", "Группа"),
        description = obj.optString("description", ""),
        memberCount = obj.optInt("member_count", members.size),
        topic = obj.optString("topic", ""),
        createdAt = obj.optLong("created_at", 0L),
        createdBy = obj.optString("created_by", ""),
        members = members,
    )
}.getOrNull()

internal fun parseCallHistory(
    json: String,
    conversations: List<DesktopConversationItem>,
): List<DesktopCallLogEntry> {
    val nameMap = conversations
        .filter { it.isDirect }
        .associate { it.id.removePrefix("d:") to it.displayName }

    return runCatching {
        val arr = JSONArray(json)
        (0 until arr.length()).map { index ->
            val item = arr.getJSONObject(index)
            val peerId = item.optString("peer_id", "")
            DesktopCallLogEntry(
                callId = item.optString("call_id", ""),
                peerId = peerId,
                displayName = nameMap[peerId] ?: peerId.take(8),
                direction = item.optString("direction", "incoming"),
                hasVideo = item.optInt("has_video", 0) != 0,
                durationSecs = item.optLong("duration_secs", 0L),
                startedAtMs = item.optLong("started_at", 0L) * 1000L,
                endedAtMs = item.optLong("ended_at", 0L) * 1000L,
                reason = item.optString("reason", "hung_up"),
            )
        }
    }.getOrDefault(emptyList())
}

internal fun parseCallAvailability(json: String): DesktopCallAvailability? =
    runCatching {
        val obj = JSONObject(json)
        val available = obj.optBoolean("available", false)
        DesktopCallAvailability(
            available = available,
            reason = obj.optString("reason", "").ifBlank { null },
            detail = obj.optString(
                "detail",
                if (available) {
                    "Маршрут для realtime-звонков готов."
                } else {
                    "Realtime-звонки недоступны на текущем маршруте."
                },
            ),
            relayOnly = obj.optBoolean("relay_only"),
            bridgeListenerConnected = obj.optBoolean("bridge_listener_connected"),
        )
    }.getOrNull()

internal fun parseActiveCalls(
    json: String,
    conversations: List<DesktopConversationItem>,
): List<DesktopActiveCall> {
    val directNameMap = conversations
        .filter { it.isDirect }
        .associate { it.id.removePrefix("d:") to it.displayName }
    val groupNameMap = conversations
        .filter { it.isGroup }
        .associate { it.id.removePrefix("g:") to it.displayName }

    return runCatching {
        val arr = JSONArray(json)
        (0 until arr.length()).map { index ->
            val item = arr.getJSONObject(index)
            val peerId = item.optString("peer", "")
            val groupId = item.optString("group_id", "").ifBlank { null }
            DesktopActiveCall(
                callId = item.optString("call_id", ""),
                peerId = peerId,
                displayName = when {
                    groupId != null -> groupNameMap[groupId] ?: "Групповой звонок"
                    peerId.isNotBlank() -> directNameMap[peerId] ?: shortCallPeerId(peerId)
                    else -> "Звонок"
                },
                hasVideo = item.optBoolean("has_video", false),
                isOutgoing = item.optBoolean("outgoing", false),
                state = item.optString("state", "Unknown"),
                groupId = groupId,
                callSessionId = item.optString("call_session_id", "").ifBlank { null },
                participants = parseParticipants(item.optJSONArray("participants")),
                mediaRoute = item.optString("media_route", "relay").ifBlank { "relay" },
            )
        }
    }.getOrDefault(emptyList())
}

internal fun parseIncomingCallEvent(
    json: String,
    conversations: List<DesktopConversationItem>,
    aliases: Map<String, String> = emptyMap(),
): DesktopIncomingCall? = runCatching {
    val obj = JSONObject(json)
    if (obj.optString("type") != "IncomingCall") {
        return@runCatching null
    }

    val directNameMap = conversations
        .filter { it.isDirect }
        .associate { it.id.removePrefix("d:") to it.displayName }
    val groupNameMap = conversations
        .filter { it.isGroup }
        .associate { it.id.removePrefix("g:") to it.displayName }
    val peerId = obj.optString("peer", "")
    val groupId = obj.optString("group_id", "").ifBlank { null }

    DesktopIncomingCall(
        callId = obj.optString("call_id", ""),
        peerId = peerId,
        displayName = when {
            groupId != null -> groupNameMap[groupId] ?: "Групповой звонок"
            peerId.isNotBlank() -> aliases[peerId] ?: directNameMap[peerId] ?: shortCallPeerId(peerId)
            else -> "Неизвестный контакт"
        },
        hasVideo = obj.optBoolean("has_video", false),
        offerSdp = obj.optString("offer_sdp", ""),
        groupId = groupId,
        callSessionId = obj.optString("call_session_id", "").ifBlank { null },
        participants = parseParticipants(obj.optJSONArray("participants")),
    )
}.getOrNull()

internal fun parseBridgeStatus(json: String): DesktopBridgeStatus? =
    runCatching {
        val obj = JSONObject(json)
        val bridgesArr = obj.optJSONArray("bridges") ?: JSONArray()
        val capabilitiesObj = obj.optJSONObject("capabilities") ?: JSONObject()
        val manifestObj = obj.optJSONObject("manifest")
        val lastOutcomeObj = obj.optJSONObject("last_outcome")

        DesktopBridgeStatus(
            mode = obj.optString("mode", "auto"),
            connectionProfile = normalizeConnectionProfile(
                obj.optString("connection_profile", DEFAULT_DESKTOP_CONNECTION_PROFILE),
            ),
            bridges = (0 until bridgesArr.length()).map { index ->
                val bridge = bridgesArr.getJSONObject(index)
                DesktopBridgeNode(
                    address = bridge.optString("address", "unknown"),
                    protocol = bridge.optString("protocol", ""),
                    reachable = bridge.optBoolean("reachable"),
                )
            },
            hasWorking = obj.optBoolean("has_working"),
            relayOnly = obj.optBoolean("relay_only"),
            irohReady = obj.optBoolean("iroh_ready"),
            transportStack = obj.optString("transport_stack", "unknown"),
            routeGranularity = obj.optString("route_granularity", "unknown"),
            relayOnlyScope = obj.optString("relay_only_scope", "disabled"),
            bridgeListenerConnected = obj.optBoolean("bridge_listener_connected"),
            bridgeListenerRoute = obj.optString("bridge_listener_route", "").ifBlank { null },
            bridgeMailboxDepth = obj.optInt("bridge_mailbox_depth", 0),
            manifestSource = manifestObj?.optString("source", "")?.ifBlank { null },
            lastRoute = lastOutcomeObj?.optString("route", "")?.ifBlank { null },
            capabilities = DesktopBridgeCapabilities(
                bridgeLiveDelivery = capabilitiesObj.optBoolean("bridge_live_delivery"),
                mailboxDelivery = capabilitiesObj.optBoolean("mailbox_delivery"),
                realtimeCalls = capabilitiesObj.optBoolean("realtime_calls"),
                largeAttachments = capabilitiesObj.optBoolean("large_attachments"),
                maxAttachmentBytes = capabilitiesObj.optLong("max_attachment_bytes", 0L),
            ),
        )
    }.getOrNull()

internal const val DEFAULT_DESKTOP_CONNECTION_PROFILE = "normal"

private fun parseParticipants(participants: JSONArray?): List<String> {
    if (participants == null) return emptyList()
    return buildList(participants.length()) {
        for (index in 0 until participants.length()) {
            val peerId = participants.optString(index)
            if (peerId.isNotBlank()) {
                add(peerId)
            }
        }
    }
}

private fun shortCallPeerId(peerId: String): String =
    peerId.take(8).ifBlank { "unknown" }

internal fun normalizeConnectionProfile(value: String?): String = when (value?.trim()?.lowercase()) {
    "auto" -> "auto"
    "normal" -> "normal"
    "mobile_saver", "battery_saver" -> "mobile_saver"
    "censored_light" -> "censored_light"
    "censored_heavy", "censored" -> "censored_heavy"
    "allowlist_only", "allowlist", "whitelist", "whitelist_only", "https_only" -> "allowlist_only"
    "incident_safe", "incident" -> "incident_safe"
    else -> DEFAULT_DESKTOP_CONNECTION_PROFILE
}

internal fun parseContactSecurity(json: String): DesktopContactSecurityInfo? = runCatching {
    val obj = JSONObject(json)
    val peerId = obj.optString("peer_id", "")
    if (peerId.isBlank()) return@runCatching null
    val groupsArr = obj.optJSONArray("safety_number_groups")
    val groups = buildList {
        if (groupsArr != null) {
            for (i in 0 until groupsArr.length()) {
                val g = groupsArr.optString(i, "")
                if (g.isNotBlank()) add(g)
            }
        }
    }
    val pendingObj = obj.optJSONObject("pending")
    val pending = pendingObj?.let { p ->
        DesktopPendingKeyChange(
            identityKeyHex = p.optString("identity_key", ""),
            ikAuthenticated = p.optBoolean("ik_authenticated", false),
            displayName = p.optString("display_name", ""),
            safetyNumber = p.optString("safety_number", ""),
            safetyNumberFormatted = p.optString("safety_number_formatted", ""),
        )
    }
    DesktopContactSecurityInfo(
        peerId = peerId,
        displayName = obj.optString("display_name", ""),
        safetyNumber = obj.optString("safety_number", ""),
        safetyNumberGroups = groups,
        safetyNumberFormatted = obj.optString("safety_number_formatted", ""),
        identityKeyHex = obj.optString("identity_key", ""),
        ikAuthenticated = obj.optBoolean("ik_authenticated", false),
        isPostQuantum = obj.optBoolean("is_post_quantum", false),
        pinned = obj.optBoolean("pinned", false),
        verified = obj.optBoolean("verified", false),
        verifiedAtMs = if (obj.isNull("verified_at_ms")) null else obj.optLong("verified_at_ms"),
        verifiedSafetyNumber = if (obj.isNull("verified_safety_number")) null else obj.optString("verified_safety_number", "").ifBlank { null },
        keyChanged = obj.optBoolean("key_changed", false),
        pending = pending,
        directP2pPolicy = obj.optString("direct_p2p_policy", "never").ifBlank { "never" },
    )
}.getOrNull()

internal fun parseContactSecuritySummary(json: String): Pair<Set<String>, Set<String>> = runCatching {
    val arr = JSONArray(json)
    val verified = mutableSetOf<String>()
    val keyChanged = mutableSetOf<String>()
    for (i in 0 until arr.length()) {
        val obj = arr.optJSONObject(i) ?: continue
        val peerId = obj.optString("peer_id", "")
        if (peerId.isBlank()) continue
        if (obj.optBoolean("verified", false)) {
            verified.add(peerId)
        }
        if (obj.optBoolean("key_changed", false)) {
            keyChanged.add(peerId)
        }
    }
    verified.toSet() to keyChanged.toSet()
}.getOrDefault(emptySet<String>() to emptySet())

internal fun extractSafetyNumberDigits(raw: String): String {
    val trimmed = raw.trim()
    val payload = when {
        trimmed.startsWith("ada://safety/v2/", ignoreCase = true) ->
            trimmed.substring("ada://safety/v2/".length)
        trimmed.startsWith("ada://safety/", ignoreCase = true) ->
            trimmed.substring("ada://safety/".length)
        else -> trimmed
    }
    return payload.filter { it.isDigit() }
}