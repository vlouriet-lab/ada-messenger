package com.ada.messenger.desktop.core

import com.ada.messenger.desktop.model.DesktopNodeRelayBundle
import com.ada.messenger.desktop.model.DesktopTurnBundleConfig
import com.ada.messenger.desktop.ui.screens.formatLocalTimeInZone
import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class DesktopStage5Test {

    @Test
    fun `smart paste and node bundle roundtrip work cleanly`() {
        val bundle = DesktopNodeRelayBundle(
            version = 1,
            label = "Home Self-Hosted",
            bridges = listOf("websocket 203.0.113.42:443 fingerprint=${"aa".repeat(32)} hostname=bridge.example.org"),
            derpRelays = listOf("https://derp.example.org"),
            useDefaultN0 = false,
            turn = DesktopTurnBundleConfig(
                url = "turns:turn.example.org:5349",
                username = "ada",
                credential = "secret",
            ),
            manifestUrl = "https://ops.example.org/manifest.json",
            manifestKeyHex = "cc".repeat(32),
        )
        val uri = DesktopNodeOnboardingHelper.encodeBundleUri(bundle)
        assertTrue(uri.startsWith(DesktopNodeOnboardingHelper.BUNDLE_SCHEME_PREFIX))

        val parsed = DesktopNodeOnboardingHelper.parseSmartInput(uri)
        assertTrue(parsed is DesktopNodeOnboardingHelper.ParsedNodeInput.Bundle)
        assertEquals(bundle, parsed.bundle)

        val turn = DesktopNodeOnboardingHelper.parseSmartInput("turns:u1:p1@turn.example.org:5349")
        assertTrue(turn is DesktopNodeOnboardingHelper.ParsedNodeInput.TurnServer)
        assertEquals("turns:turn.example.org:5349", turn.url)
        assertEquals("u1", turn.username)
        assertEquals("p1", turn.credential)

        val derp = DesktopNodeOnboardingHelper.parseSmartInput("https://relay.example.org/")
        assertTrue(derp is DesktopNodeOnboardingHelper.ParsedNodeInput.DerpRelay)
        assertEquals("https://relay.example.org", derp.url)
    }

    @Test
    fun `local time formatter applies timezone offset instead of raw UTC`() {
        // 2026-01-15T10:30:00Z
        val epochMs = 1768473000000L
        assertEquals("10:30", formatLocalTimeInZone(epochMs, ZoneId.of("UTC")))
        assertEquals("13:30", formatLocalTimeInZone(epochMs, ZoneId.of("UTC+03:00")))
        assertEquals("05:30", formatLocalTimeInZone(epochMs, ZoneId.of("UTC-05:00")))
    }

    @Test
    fun `parsers decode replies reactions edits and group members`() {
        val messagesJson = """
            [
              {
                "id": "m1",
                "sender": "peerA",
                "sender_name": "Alice",
                "text": "Updated hello",
                "timestamp_ms": 1768473000000,
                "is_mine": true,
                "status": "delivered",
                "kind": "text",
                "reply_to_id": "m0",
                "reply_to_text": "Original question",
                "reactions": {"👍": 2, "🔥": 1},
                "my_reactions": ["👍"],
                "is_edited": true
              }
            ]
        """.trimIndent()
        val parsedMsgs = parseMessages(messagesJson)
        assertEquals(1, parsedMsgs.size)
        val msg = parsedMsgs.first()
        assertEquals("m0", msg.replyToId)
        assertEquals("Original question", msg.replyToText)
        assertEquals(mapOf("👍" to 2, "🔥" to 1), msg.reactions)
        assertEquals(setOf("👍"), msg.myReactions)
        assertTrue(msg.isEdited)

        val groupJson = """
            {
              "id": "abcdef0123456789abcdef0123456789",
              "name": "Mesh Crew",
              "description": "P2P",
              "member_count": 2,
              "topic": "topic1",
              "created_at": 1700000000,
              "created_by": "peerA",
              "members": [
                {"peer_id": "peerA", "display_name": "Alice", "role": "Owner"},
                {"peer_id": "peerB", "display_name": "Bob", "role": "Member"}
              ]
            }
        """.trimIndent()
        val group = parseGroupInfo(groupJson, mapOf("peerB" to "Bobby"))!!
        assertEquals("Mesh Crew", group.name)
        assertEquals(2, group.members.size)
        assertEquals("Bobby", group.members[1].displayName)
        assertEquals("Owner", group.members[0].role)
    }
}
