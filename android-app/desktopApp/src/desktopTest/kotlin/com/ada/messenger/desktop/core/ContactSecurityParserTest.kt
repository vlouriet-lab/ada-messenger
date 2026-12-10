package com.ada.messenger.desktop.core

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class ContactSecurityParserTest {
    @Test
    fun parsesContactSecurityWithPendingSafetyNumberAndPqFlag() {
        val sampleJson = """
            {
              "peer_id": "peerA==",
              "display_name": "Alice",
              "safety_number": "123456789012345678901234567890123456789012345678901234567890",
              "safety_number_groups": ["12345","67890","12345","67890","12345","67890","12345","67890","12345","67890","12345","67890"],
              "safety_number_formatted": "12345 67890 12345 67890 12345 67890 12345 67890 12345 67890 12345 67890",
              "identity_key": "aabbcc",
              "ik_authenticated": false,
              "is_post_quantum": false,
              "pinned": true,
              "verified": false,
              "direct_p2p_policy": "never",
              "verified_at_ms": null,
              "verified_safety_number": null,
              "key_changed": true,
              "pending": {
                "identity_key": "ddeeff",
                "ik_authenticated": true,
                "display_name": "Alice New",
                "safety_number": "098765432109876543210987654321098765432109876543210987654321",
                "safety_number_formatted": "09876 54321 09876 54321 09876 54321 09876 54321 09876 54321 09876 54321"
              }
            }
        """.trimIndent()

        val parsed = parseContactSecurity(sampleJson)
        assertNotNull(parsed)
        assertEquals("peerA==", parsed.peerId)
        assertFalse(parsed.ikAuthenticated)
        assertFalse(parsed.isPostQuantum)
        assertTrue(parsed.keyChanged)
        assertEquals("never", parsed.directP2pPolicy)
        assertEquals(12, parsed.safetyNumberGroups.size)

        val pending = parsed.pending
        assertNotNull(pending)
        assertTrue(pending.ikAuthenticated)
        assertEquals("098765432109876543210987654321098765432109876543210987654321", pending.safetyNumber)
    }

    @Test
    fun summarizesVerifiedAndKeyChangedPeersIndependently() {
        val listJson = """
            [
              {"peer_id": "p1", "verified": true, "key_changed": false},
              {"peer_id": "p2", "verified": false, "key_changed": true},
              {"peer_id": "p3", "verified": true, "key_changed": true}
            ]
        """.trimIndent()

        val (verified, keyChanged) = parseContactSecuritySummary(listJson)
        assertEquals(setOf("p1", "p3"), verified)
        assertEquals(setOf("p2", "p3"), keyChanged)
    }

    @Test
    fun extractsSafetyNumberDigitsFromV2V1AndFormattedStrings() {
        val digits = "1234567890".repeat(6)
        assertEquals(digits, extractSafetyNumberDigits("ada://safety/v2/$digits"))
        assertEquals(digits, extractSafetyNumberDigits("ADA://SAFETY/V2/$digits"))
        assertEquals(digits, extractSafetyNumberDigits("ada://safety/$digits"))
        assertEquals(digits, extractSafetyNumberDigits(digits.chunked(5).joinToString(" ")))
    }

    @Test
    fun desktopPreferencesDefaultP2pRadioToOptInFalse() {
        val defaults = DesktopPreferences()
        assertFalse(defaults.p2pRadioEnabled, "Desktop LAN multicast radio mesh must be opt-in (false by default)")
    }
}
