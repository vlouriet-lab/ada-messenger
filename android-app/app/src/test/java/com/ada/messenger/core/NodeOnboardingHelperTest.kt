package com.ada.messenger.core

import org.junit.Assert.*
import org.junit.Test

class NodeOnboardingHelperTest {

    @Test
    fun `smart input detects derp relay turn bridge manifest publisher key and bundle`() {
        val derp = NodeOnboardingHelper.parseSmartInput("https://derp.community.example/")
        assertTrue(derp is NodeOnboardingHelper.ParsedNodeInput.DerpRelay)
        assertEquals("https://derp.community.example", (derp as NodeOnboardingHelper.ParsedNodeInput.DerpRelay).url)
        assertEquals("derp.community.example", derp.host)
        assertEquals(443, derp.port)

        val turn = NodeOnboardingHelper.parseSmartInput("turns:alice:s3cr3t@turn.community.example:5349?transport=tcp")
        assertTrue(turn is NodeOnboardingHelper.ParsedNodeInput.TurnServer)
        val t = turn as NodeOnboardingHelper.ParsedNodeInput.TurnServer
        assertEquals("turns:turn.community.example:5349?transport=tcp", t.url)
        assertEquals("alice", t.username)
        assertEquals("s3cr3t", t.credential)
        assertTrue(t.usesTls)

        val bridge = NodeOnboardingHelper.parseSmartInput(
            "bridge websocket 203.0.113.10:443 fingerprint=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa hostname=edge.example.org"
        )
        assertTrue(bridge is NodeOnboardingHelper.ParsedNodeInput.BridgeLine)
        val b = bridge as NodeOnboardingHelper.ParsedNodeInput.BridgeLine
        assertEquals("websocket", b.protocol)
        assertEquals("203.0.113.10", b.host)
        assertEquals(443, b.port)
        assertEquals("edge.example.org", b.sniHost)
        assertTrue(b.usesTls)

        val pubKey = "0123456789abcdef".repeat(4)
        val parsedKey = NodeOnboardingHelper.parseSmartInput(pubKey.uppercase())
        assertTrue(parsedKey is NodeOnboardingHelper.ParsedNodeInput.PublisherKey)
        assertEquals(pubKey, (parsedKey as NodeOnboardingHelper.ParsedNodeInput.PublisherKey).keyHex)

        val manifestUrl = NodeOnboardingHelper.parseSmartInput("https://ops.example.org/bridge-manifest.json")
        assertTrue(manifestUrl is NodeOnboardingHelper.ParsedNodeInput.SignedManifest)
        assertTrue((manifestUrl as NodeOnboardingHelper.ParsedNodeInput.SignedManifest).isUrl)
    }

    @Test
    fun `node bundle uri roundtrips cleanly`() {
        val original = NodeOnboardingHelper.NodeRelayBundle(
            version = 1,
            label = "Family Relay Pack",
            bridges = listOf("websocket 203.0.113.10:443 fingerprint=${"aa".repeat(32)} hostname=edge.example.org"),
            derpRelays = listOf("https://derp1.example.org", "https://derp2.example.org"),
            useDefaultN0 = false,
            turn = NodeOnboardingHelper.TurnBundleConfig(
                url = "turns:turn.example.org:5349",
                username = "ada",
                credential = "pass",
            ),
            manifestUrl = "https://ops.example.org/manifest.json",
            manifestKeyHex = "bb".repeat(32),
        )
        val uri = NodeOnboardingHelper.encodeBundleUri(original)
        assertTrue(uri.startsWith(NodeOnboardingHelper.BUNDLE_SCHEME_PREFIX))

        val parsed = NodeOnboardingHelper.parseSmartInput(uri)
        assertTrue(parsed is NodeOnboardingHelper.ParsedNodeInput.Bundle)
        val decoded = (parsed as NodeOnboardingHelper.ParsedNodeInput.Bundle).bundle
        assertEquals(original, decoded)
    }
}
