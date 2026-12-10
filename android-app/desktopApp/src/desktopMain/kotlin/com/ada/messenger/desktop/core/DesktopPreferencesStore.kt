package com.ada.messenger.desktop.core

import com.ada.messenger.desktop.ui.theme.ThemeMode
import org.json.JSONObject
import java.nio.file.Files
import java.nio.file.Path

const val DEFAULT_DESKTOP_SYNC_PORT = 47821

data class DesktopPreferences(
    val themeMode: ThemeMode = ThemeMode.SYSTEM,
    val customManifestUrl: String = "",
    val customManifestPublicKey: String = "",
    val contactAliases: Map<String, String> = emptyMap(),
    val allowPublicTurnFallback: Boolean = false,
    val customTurnUrl: String = "",
    val customTurnUsername: String = "",
    val customTurnCredential: String = "",
    val allowScreenshots: Boolean = false,
    val lockOnMinimize: Boolean = true,
    val syncServerPort: Int = DEFAULT_DESKTOP_SYNC_PORT,
    val patternRecheckIntervalDays: Int = 7,
    val wipeOnMaxPinFailures: Boolean = false,
    val p2pRadioEnabled: Boolean = false,
    val minimizeToTrayOnClose: Boolean = true,
    val hideNotificationPreview: Boolean = true,
) {
    val usesThirdPartyTurn: Boolean get() = allowPublicTurnFallback || customTurnUrl.isNotBlank()
}

class DesktopPreferencesStore private constructor(internal val prefsPath: Path) {
    init {
        Files.createDirectories(prefsPath.parent)
    }

    fun load(): DesktopPreferences {
        if (!Files.isRegularFile(prefsPath)) return DesktopPreferences()
        return runCatching {
            val json = JSONObject(Files.readString(prefsPath))
            DesktopPreferences(
                themeMode = parseThemeMode(json.optString("themeMode", ThemeMode.SYSTEM.name)),
                customManifestUrl = json.optString("customManifestUrl", "").trim(),
                customManifestPublicKey = json.optString("customManifestPublicKey", "").trim(),
                contactAliases = json.optJSONObject("contactAliases")
                    ?.let(::parseContactAliases)
                    .orEmpty(),
                allowPublicTurnFallback = json.optBoolean("allowPublicTurnFallback", false),
                customTurnUrl = json.optString("customTurnUrl", "").trim(),
                customTurnUsername = json.optString("customTurnUsername", "").trim(),
                customTurnCredential = json.optString("customTurnCredential", "").trim(),
                allowScreenshots = json.optBoolean("allowScreenshots", false),
                lockOnMinimize = json.optBoolean("lockOnMinimize", true),
                syncServerPort = json.optInt("syncServerPort", DEFAULT_DESKTOP_SYNC_PORT).let {
                    if (it in 1024..65535) it else DEFAULT_DESKTOP_SYNC_PORT
                },
                patternRecheckIntervalDays = json.optInt("patternRecheckIntervalDays", 7).coerceAtLeast(0),
                wipeOnMaxPinFailures = json.optBoolean("wipeOnMaxPinFailures", false),
                p2pRadioEnabled = json.optBoolean("p2pRadioEnabled", false),
                minimizeToTrayOnClose = json.optBoolean("minimizeToTrayOnClose", true),
                hideNotificationPreview = json.optBoolean("hideNotificationPreview", true),
            )
        }.getOrDefault(DesktopPreferences())
    }

    fun saveSecuritySettings(
        allowScreenshots: Boolean? = null,
        lockOnMinimize: Boolean? = null,
        syncServerPort: Int? = null,
        patternRecheckIntervalDays: Int? = null,
        wipeOnMaxPinFailures: Boolean? = null,
    ): DesktopPreferences {
        val current = load()
        val updated = current.copy(
            allowScreenshots = allowScreenshots ?: current.allowScreenshots,
            lockOnMinimize = lockOnMinimize ?: current.lockOnMinimize,
            syncServerPort = syncServerPort?.takeIf { it in 1024..65535 } ?: current.syncServerPort,
            patternRecheckIntervalDays = patternRecheckIntervalDays?.coerceAtLeast(0)
                ?: current.patternRecheckIntervalDays,
            wipeOnMaxPinFailures = wipeOnMaxPinFailures ?: current.wipeOnMaxPinFailures,
        )
        save(updated)
        return updated
    }

    fun saveP2pRadioEnabled(enabled: Boolean): DesktopPreferences {
        val updated = load().copy(p2pRadioEnabled = enabled)
        save(updated)
        return updated
    }

    fun saveTrayAndNotificationSettings(
        minimizeToTrayOnClose: Boolean? = null,
        hideNotificationPreview: Boolean? = null,
    ): DesktopPreferences {
        val cur = load()
        val updated = cur.copy(
            minimizeToTrayOnClose = minimizeToTrayOnClose ?: cur.minimizeToTrayOnClose,
            hideNotificationPreview = hideNotificationPreview ?: cur.hideNotificationPreview,
        )
        save(updated)
        return updated
    }

    fun saveTurnSettings(
        allowPublicTurnFallback: Boolean,
        customTurnUrl: String,
        customTurnUsername: String,
        customTurnCredential: String,
    ) {
        val current = load()
        save(
            current.copy(
                allowPublicTurnFallback = allowPublicTurnFallback,
                customTurnUrl = customTurnUrl.trim(),
                customTurnUsername = customTurnUsername.trim(),
                customTurnCredential = customTurnCredential.trim(),
            ),
        )
    }

    fun saveThemeMode(themeMode: ThemeMode) {
        val current = load()
        save(current.copy(themeMode = themeMode))
    }

    fun saveCustomBridgeBootstrap(manifestUrl: String, trustedPublicKeyHex: String) {
        val current = load()
        save(
            current.copy(
                customManifestUrl = manifestUrl.trim(),
                customManifestPublicKey = trustedPublicKeyHex.trim(),
            ),
        )
    }

    fun saveContactAlias(peerId: String, displayName: String) {
        val normalizedPeerId = peerId.trim()
        if (normalizedPeerId.isBlank()) return

        val current = load()
        val aliases = current.contactAliases.toMutableMap()
        val normalizedName = displayName.trim()
        if (normalizedName.isBlank()) {
            aliases.remove(normalizedPeerId)
        } else {
            aliases[normalizedPeerId] = normalizedName
        }
        save(current.copy(contactAliases = aliases.toSortedMap()))
    }

    fun contactAliases(): Map<String, String> = load().contactAliases

    fun deleteAll() {
        runCatching { Files.deleteIfExists(prefsPath) }
    }

    private fun save(preferences: DesktopPreferences) {
        val aliasesJson = JSONObject().apply {
            preferences.contactAliases
                .toSortedMap()
                .forEach { (peerId, displayName) ->
                    put(peerId, displayName)
                }
        }
        val json = JSONObject()
            .put("themeMode", preferences.themeMode.name)
            .put("customManifestUrl", preferences.customManifestUrl)
            .put("customManifestPublicKey", preferences.customManifestPublicKey)
            .put("contactAliases", aliasesJson)
            .put("allowPublicTurnFallback", preferences.allowPublicTurnFallback)
            .put("customTurnUrl", preferences.customTurnUrl)
            .put("customTurnUsername", preferences.customTurnUsername)
            .put("customTurnCredential", preferences.customTurnCredential)
            .put("allowScreenshots", preferences.allowScreenshots)
            .put("lockOnMinimize", preferences.lockOnMinimize)
            .put("syncServerPort", preferences.syncServerPort)
            .put("patternRecheckIntervalDays", preferences.patternRecheckIntervalDays)
            .put("wipeOnMaxPinFailures", preferences.wipeOnMaxPinFailures)
            .put("p2pRadioEnabled", preferences.p2pRadioEnabled)
            .put("minimizeToTrayOnClose", preferences.minimizeToTrayOnClose)
            .put("hideNotificationPreview", preferences.hideNotificationPreview)
        Files.createDirectories(prefsPath.parent)
        Files.writeString(prefsPath, json.toString(2))
    }

    private fun parseContactAliases(json: JSONObject): Map<String, String> =
        buildMap {
            json.keys().forEach { key ->
                val displayName = json.optString(key, "").trim()
                if (displayName.isNotBlank()) {
                    put(key, displayName)
                }
            }
        }

    private fun parseThemeMode(rawValue: String): ThemeMode = when (rawValue.trim().uppercase()) {
        ThemeMode.LIGHT.name -> ThemeMode.LIGHT
        ThemeMode.DARK.name -> ThemeMode.DARK
        else -> ThemeMode.SYSTEM
    }

    companion object {
        fun default(): DesktopPreferencesStore =
            DesktopPreferencesStore(DesktopIdentityStore.defaultBaseDir().resolve("desktop-settings.json"))
    }
}
