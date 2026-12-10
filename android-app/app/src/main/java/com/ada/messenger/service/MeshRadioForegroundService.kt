package com.ada.messenger.service

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.os.BatteryManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationCompat
import com.ada.messenger.MainActivity
import com.ada.messenger.R
import com.ada.messenger.core.AdaCoreHolder
import com.ada.messenger.core.LocalMeshManager
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.lang.ref.WeakReference

/**
 * Dedicated `connectedDevice` ForegroundService for Off-Grid Radio Mesh
 * (BLE Coded PHY / L2CAP CoC, Wi-Fi Aware NAN + Datapath, Wi-Fi Direct).
 *
 * Stage 4 guarantees:
 *  - Uses `FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE` on Android 10+/14+ so Android Doze
 *    does not suspend Bluetooth/Wi-Fi radio sessions after ~10 minutes in background.
 *  - Acquires a bounded `PARTIAL_WAKE_LOCK` renewed periodically while active and always
 *    released on shutdown.
 *  - Battery Governor dynamically adapts beacon & scan cadence across Normal (>30%),
 *    Eco (15..30% or Power Save), and Critical (<15% unplugged) tiers.
 */
class MeshRadioForegroundService : Service() {

    companion object {
        private const val TAG = "MeshRadioFgs"
        private const val CHANNEL_ID = "ada_mesh_radio_channel"
        private const val NOTIF_ID = 4401
        private const val WAKELOCK_TIMEOUT_MS = 15 * 60 * 1000L
        private const val WAKELOCK_RENEW_MS = 12 * 60 * 1000L

        @Volatile
        private var serviceRef: WeakReference<MeshRadioForegroundService>? = null

        fun isRunning(): Boolean = serviceRef?.get() != null

        fun start(context: Context) {
            val intent = Intent(context, MeshRadioForegroundService::class.java)
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    context.startForegroundService(intent)
                } else {
                    context.startService(intent)
                }
            } catch (e: Exception) {
                Log.w(TAG, "Failed to start MeshRadioForegroundService; starting mesh directly: ${e.message}")
                LocalMeshManager.getInstance(context.applicationContext, AdaCoreHolder.instance).start()
            }
        }

        fun stop(context: Context) {
            runCatching {
                context.stopService(Intent(context, MeshRadioForegroundService::class.java))
            }
            LocalMeshManager.getInstance(context.applicationContext, AdaCoreHolder.instance).stop()
        }
    }

    private val serviceScope = CoroutineScope(Dispatchers.IO + SupervisorJob())
    private var wakeLock: PowerManager.WakeLock? = null
    private var wakeLockRenewJob: Job? = null
    private var beaconLoopJob: Job? = null
    private var batteryReceiver: BroadcastReceiver? = null
    private lateinit var meshManager: LocalMeshManager

    @Volatile
    private var currentTier: LocalMeshManager.BatteryTier = LocalMeshManager.BatteryTier.NORMAL

    override fun onCreate() {
        super.onCreate()
        serviceRef = WeakReference(this)
        meshManager = LocalMeshManager.getInstance(applicationContext, AdaCoreHolder.instance)
        ensureNotificationChannel()
        registerBatteryGovernor()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val notification = buildNotification()
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                    NOTIF_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
                )
            } else {
                startForeground(NOTIF_ID, notification)
            }
        } catch (e: SecurityException) {
            Log.e(TAG, "Missing connectedDevice runtime permissions for MeshRadioForegroundService", e)
            stopSelf()
            return START_NOT_STICKY
        }

        acquireWakeLock()
        evaluateBatteryState(registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED)))
        meshManager.start()
        startWakeLockRenewal()
        startBeaconAndStatusLoop()
        return START_STICKY
    }

    override fun onDestroy() {
        serviceRef = null
        beaconLoopJob?.cancel()
        beaconLoopJob = null
        wakeLockRenewJob?.cancel()
        wakeLockRenewJob = null
        unregisterBatteryGovernor()
        meshManager.stop()
        releaseWakeLock()
        serviceScope.cancel()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun ensureNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val nm = getSystemService(NotificationManager::class.java)
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Off-Grid Radio Mesh",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description = "Фоновая работа локальной радиосети (BLE / Wi-Fi Aware / Wi-Fi Direct)"
                setShowBadge(false)
            }
            nm.createNotificationChannel(channel)
        }
    }

    private fun buildNotification(): Notification {
        val launchIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP
        }
        val pi = PendingIntent.getActivity(
            this,
            NOTIF_ID,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val status = meshManager.getStatus()
        val contentText = buildString {
            append("Пиров в эфире: ${status.totalPeerCount}")
            if (status.isNanDatapathActive) append(" • NAN Datapath")
            append(" • ${currentTier.label}")
        }
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle("ADA Off-Grid Radio Mesh")
            .setContentText(contentText)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setContentIntent(pi)
            .build()
    }

    private fun updateNotification() {
        runCatching {
            val nm = getSystemService(NotificationManager::class.java)
            nm.notify(NOTIF_ID, buildNotification())
        }
    }

    private fun acquireWakeLock() {
        try {
            if (wakeLock?.isHeld == true) return
            releaseWakeLock()
            val pm = getSystemService(POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "ADA::OffGridMeshRadio").apply {
                setReferenceCounted(false)
                acquire(WAKELOCK_TIMEOUT_MS)
            }
        } catch (e: Exception) {
            Log.w(TAG, "Failed to acquire MeshRadio WakeLock: ${e.message}")
        }
    }

    private fun releaseWakeLock() {
        try {
            wakeLock?.let { if (it.isHeld) it.release() }
        } catch (_: Exception) {
        }
        wakeLock = null
    }

    private fun startWakeLockRenewal() {
        if (wakeLockRenewJob?.isActive == true) return
        wakeLockRenewJob = serviceScope.launch {
            while (isActive) {
                delay(WAKELOCK_RENEW_MS)
                if (currentTier != LocalMeshManager.BatteryTier.CRITICAL) {
                    acquireWakeLock()
                } else {
                    // Preserve battery when critically low (<15% unplugged)
                    releaseWakeLock()
                }
            }
        }
    }

    private fun startBeaconAndStatusLoop() {
        if (beaconLoopJob?.isActive == true) return
        beaconLoopJob = serviceScope.launch {
            while (isActive) {
                try {
                    meshManager.broadcastSignedBeacon()
                    updateNotification()
                } catch (e: Exception) {
                    Log.d(TAG, "Mesh beacon tick error: ${e.message}")
                }
                delay(currentTier.beaconIntervalMs)
            }
        }
    }

    private fun registerBatteryGovernor() {
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_BATTERY_CHANGED)
            addAction(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
        }
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                val batteryIntent = if (intent?.action == Intent.ACTION_BATTERY_CHANGED) {
                    intent
                } else {
                    registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
                }
                evaluateBatteryState(batteryIntent)
            }
        }
        batteryReceiver = receiver
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            registerReceiver(receiver, filter)
        }
    }

    private fun unregisterBatteryGovernor() {
        batteryReceiver?.let {
            runCatching { unregisterReceiver(it) }
        }
        batteryReceiver = null
    }

    private fun evaluateBatteryState(batteryIntent: Intent?) {
        val level = batteryIntent?.getIntExtra(BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = batteryIntent?.getIntExtra(BatteryManager.EXTRA_SCALE, 100) ?: 100
        val pct = if (level >= 0 && scale > 0) (level * 100) / scale else 100
        val status = batteryIntent?.getIntExtra(BatteryManager.EXTRA_STATUS, -1) ?: -1
        val isCharging = status == BatteryManager.BATTERY_STATUS_CHARGING ||
            status == BatteryManager.BATTERY_STATUS_FULL
        val pm = getSystemService(POWER_SERVICE) as PowerManager
        val isPowerSave = pm.isPowerSaveMode

        val newTier = when {
            isCharging -> LocalMeshManager.BatteryTier.NORMAL
            pct < 15 -> LocalMeshManager.BatteryTier.CRITICAL
            pct <= 30 || isPowerSave -> LocalMeshManager.BatteryTier.ECO
            else -> LocalMeshManager.BatteryTier.NORMAL
        }

        if (newTier != currentTier) {
            currentTier = newTier
            Log.i(TAG, "Battery Governor switched to $newTier (battery=$pct%, charging=$isCharging, powerSave=$isPowerSave)")
            meshManager.applyBatteryTier(newTier)
            if (newTier == LocalMeshManager.BatteryTier.CRITICAL) {
                releaseWakeLock()
            } else {
                acquireWakeLock()
            }
            updateNotification()
        }
    }
}
