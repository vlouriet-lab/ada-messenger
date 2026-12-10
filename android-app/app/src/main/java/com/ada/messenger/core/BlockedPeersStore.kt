package com.ada.messenger.core

import android.content.Context

private const val BLOCKED_PEERS_PREFS = "ada_blocked_peers_v1"
private const val KEY_BLOCKED_SET = "blocked_peer_ids"

/**
 * Persistent local blocklist for unwanted or unknown peers.
 *
 * Blocking a peer suppresses incoming message/call notifications, filters their
 * direct conversation from the chat list, and auto-declines incoming 1:1 calls.
 */
class BlockedPeersStore(context: Context) {
    private val prefs = context.getSharedPreferences(BLOCKED_PEERS_PREFS, Context.MODE_PRIVATE)

    fun getBlockedPeers(): Set<String> =
        prefs.getStringSet(KEY_BLOCKED_SET, emptySet())
            ?.map { it.trim() }
            ?.filter { it.isNotEmpty() }
            ?.toSet()
            ?: emptySet()

    fun isBlocked(peerIdB64: String?): Boolean {
        val key = peerIdB64?.trim().orEmpty()
        if (key.isEmpty()) return false
        return key in getBlockedPeers()
    }

    fun block(peerIdB64: String): Set<String> {
        val key = peerIdB64.trim()
        if (key.isEmpty()) return getBlockedPeers()
        val updated = getBlockedPeers() + key
        prefs.edit().putStringSet(KEY_BLOCKED_SET, updated).apply()
        return updated
    }

    fun unblock(peerIdB64: String): Set<String> {
        val key = peerIdB64.trim()
        val updated = getBlockedPeers() - key
        prefs.edit().putStringSet(KEY_BLOCKED_SET, updated).apply()
        return updated
    }

    fun clearAll() {
        prefs.edit().clear().commit()
    }
}
