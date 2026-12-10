package com.ada.messenger.desktop.ui.screens

import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter

private val LOCAL_HH_MM_FORMATTER: DateTimeFormatter = DateTimeFormatter.ofPattern("HH:mm")

internal actual fun formatLocalTime(timestampMs: Long): String =
    formatLocalTimeInZone(timestampMs, ZoneId.systemDefault())

internal fun formatLocalTimeInZone(timestampMs: Long, zoneId: ZoneId): String {
    if (timestampMs <= 0L) return ""
    return Instant.ofEpochMilli(timestampMs)
        .atZone(zoneId)
        .format(LOCAL_HH_MM_FORMATTER)
}
