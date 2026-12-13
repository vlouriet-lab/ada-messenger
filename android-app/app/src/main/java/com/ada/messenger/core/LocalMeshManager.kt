package com.ada.messenger.core

import android.annotation.SuppressLint
import android.bluetooth.*
import android.bluetooth.le.*
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.aware.*
import android.net.wifi.p2p.WifiP2pConfig
import android.net.wifi.p2p.WifiP2pDevice
import android.net.wifi.p2p.WifiP2pManager
import android.net.wifi.p2p.nsd.WifiP2pDnsSdServiceInfo
import android.net.wifi.p2p.nsd.WifiP2pDnsSdServiceRequest
import android.os.Build
import android.os.ParcelUuid
import android.util.Log
import kotlinx.coroutines.*
import org.json.JSONArray
import java.io.InputStream
import java.net.Inet6Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import kotlin.random.Random

/**
 * Hardened Off-Grid Radio Mesh transport manager for Android (Stage 4):
 *  - BLE Coded PHY (S=8) + L2CAP CoC & fallback BLE GATT
 *  - Wi-Fi Aware (NAN) Discovery Messages (<= 240B) + auto-upgraded high-speed NAN Datapath (> 50 KB)
 *  - Wi-Fi Direct via DNS-SD (`_ada_mesh._tcp`) with ServerSocket bound strictly to the P2P interface
 *  - 5G Sidelink (PC5) passive hardware telemetry detection ONLY (clearly marked telemetry-only)
 *
 * Security invariants enforced in Stage 4:
 *  1. Zero unauthenticated route overwrites: `peerRouteMap` is populated exclusively from
 *     Rust's `meshRadioListRoutesJson()`, which requires an Ed25519-signed rotating `BeaconV2`
 *     from a known contact.
 *  2. Zero broadcast fanout to unrelated/foreign clients: `sendBytes` transmits ONLY to the
 *     authenticated route bound to `peerB64`.
 *  3. Single framing layer per transport (no double decoding): stream transports use
 *     `MeshFrameCodec.Decoder` once and hand each decoded `CompactFrame` directly to
 *     `onReceivedRadioBytes()`; datagram transports (NAN `sendMessage`) feed `onReceivedRadioBytes()`
 *     directly without touching `MeshFrameCodec`.
 *  4. Wi-Fi Direct binds strictly to `WifiP2pInfo.groupOwnerAddress` (never `0.0.0.0`) and only
 *     connects to peers advertising `_ada_mesh._tcp` DNS-SD service with cooldown & concurrency caps.
 *  5. `isDtnRelayEnabled` directly controls Rust multi-hop relay (`meshRadioSetDtnRelayEnabled`)
 *     and Kotlin relay forwarding.
 */
@SuppressLint("MissingPermission")
class LocalMeshManager(private val context: Context, private val core: AdaCore?) {

    enum class BatteryTier(val beaconIntervalMs: Long, val label: String) {
        NORMAL(10_000L, "Обычный"),
        ECO(30_000L, "Энергосбережение"),
        CRITICAL(60_000L, "Критический заряд (<15%)"),
    }

    companion object {
        private const val TAG = "LocalMeshManager"
        private const val DEFAULT_BLE_MTU = 23
        private const val REQUESTED_BLE_MTU = 517
        private const val GATT_WRITE_OVERHEAD = 3

        const val TRANSPORT_BLE_CODED = 1
        const val TRANSPORT_WIFI_AWARE = 2
        const val TRANSPORT_CELLULAR_SIDELINK = 3
        const val TRANSPORT_LAN_MULTICAST = 4

        const val NAN_SERVICE_NAME = "ada_mesh_nan_v1"
        private const val WIFI_DIRECT_SERVICE_INSTANCE = "ada_mesh"
        private const val WIFI_DIRECT_SERVICE_TYPE = "_ada_mesh._tcp"
        private const val WIFI_DIRECT_PORT = 8888
        private const val MAX_WIFI_DIRECT_SOCKETS = 8
        private const val WIFI_DIRECT_CONNECT_COOLDOWN_MS = 60_000L

        /** Auto-upgrade threshold to Wi-Fi Aware NAN Datapath for files / large payloads (50 KB). */
        const val NAN_DATAPATH_THRESHOLD_BYTES = 50 * 1024
        /** Safe payload ceiling for Wi-Fi Aware Discovery Session `sendMessage` (Android hard limit 255B). */
        private const val NAN_DISCOVERY_MAX_FRAME_BYTES = 240

        private const val FRAME_TYPE_BEACON = 0x01
        private const val FRAME_TYPE_DATA_CONFIRM = 0x03
        private const val FRAME_TYPE_DATA_NONCONF = 0x04
        private const val FRAME_TYPE_ACK = 0x05

        @Volatile
        private var instance: LocalMeshManager? = null

        fun getInstance(context: Context, core: AdaCore?): LocalMeshManager {
            instance?.updateCore(core)
            return instance ?: synchronized(this) {
                instance?.also {
                    it.updateCore(core)
                } ?: LocalMeshManager(context.applicationContext, core).also { instance = it }
            }
        }

        val SERVICE_UUID: java.util.UUID = java.util.UUID.fromString("A0B1C2D3-E4F5-4A6B-8C9D-0123456789AB")
        val WRITE_CHAR_UUID: java.util.UUID = java.util.UUID.fromString("A0B1C2D3-E4F5-4A6B-8C9D-0123456789AC")
    }

    @Volatile
    private var coreRef: AdaCore? = core

    private val bluetoothManager = context.getSystemService(Context.BLUETOOTH_SERVICE) as android.bluetooth.BluetoothManager
    private val bluetoothAdapter = bluetoothManager.adapter
    private val connectivityManager: ConnectivityManager? by lazy {
        context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
    }
    private var gattServer: BluetoothGattServer? = null

    // Connected GATT client devices keyed by BLE MAC
    private val connectedClients = ConcurrentHashMap<String, BluetoothGatt>()
    private val bleMtuByRoute = ConcurrentHashMap<String, Int>()
    private val bleWriteLock = Any()
    private val bleWriteQueues = HashMap<String, java.util.ArrayDeque<ByteArray>>()
    private val bleWriteInFlight = HashSet<String>()

    // --- BLE Coded PHY + L2CAP CoC ---
    private var l2capServerSocket: BluetoothServerSocket? = null
    private var codedAdvCallback: AdvertisingSetCallback? = null
    private var codedScanCallback: ScanCallback? = null
    private var allocatedPsm: Int = 0
    private val l2capSockets = ConcurrentHashMap<String, BluetoothSocket>()
    private val l2capWriteLocks = ConcurrentHashMap<String, Any>()
    @Volatile
    var isCodedPhyActive: Boolean = false
        private set

    // --- Wi-Fi Aware (NAN) Discovery + High-Speed NAN Datapath (>50 KB) ---
    private val wifiAwareManager: WifiAwareManager? by lazy {
        context.getSystemService(Context.WIFI_AWARE_SERVICE) as? WifiAwareManager
    }
    private var wifiAwareSession: WifiAwareSession? = null
    private var nanPublishSession: PublishDiscoverySession? = null
    private var nanSubscribeSession: SubscribeDiscoverySession? = null
    private val nanPeersByRoute = ConcurrentHashMap<String, PeerHandle>()
    private val nanPeerIsPublisher = ConcurrentHashMap<String, Boolean>()
    private val nanDatapathSockets = ConcurrentHashMap<String, Socket>()
    private val nanDatapathServers = CopyOnWriteArrayList<ServerSocket>()
    private val nanNetworkCallbacks = ConcurrentHashMap<String, ConnectivityManager.NetworkCallback>()
    private val nanPendingDatapathPayloads = ConcurrentHashMap<String, java.util.concurrent.ConcurrentLinkedQueue<ByteArray>>()

    // --- 5G Sidelink (PC5) — TELEMETRY-ONLY passive interface detection ---
    private var sidelinkMonitorJob: Job? = null
    @Volatile
    var detectedSidelinkInterface: String? = null
        private set

    // Authenticated routes synced EXCLUSIVELY from Rust's Ed25519-verified BeaconV2 table:
    // Base64 PeerId -> authenticated routeId (MAC / nan_<hash> / P2P IP)
    private val peerRouteMap = ConcurrentHashMap<String, String>()
    private val peerTransportMap = ConcurrentHashMap<String, Int>()
    private val routeStateLock = Any()
    private val routeDecoders = HashMap<String, MeshFrameCodec.Decoder>()
    private val socketWriteLocks = ConcurrentHashMap<Socket, Any>()

    @Volatile
    private var isRunning = false
    @Volatile
    private var currentBatteryTier: BatteryTier = BatteryTier.NORMAL

    /** True only when Wi-Fi Direct P2P channel successfully initialised (no hotspot conflict). */
    val isWifiDirectActive: Boolean get() = wifiP2pChannel != null
    val isNanDatapathActive: Boolean get() = nanDatapathSockets.isNotEmpty()

    // --- Wi-Fi Direct Variables (DNS-SD scoped, P2P-interface bound) ---
    private val wifiP2pManager: WifiP2pManager? by lazy {
        context.getSystemService(Context.WIFI_P2P_SERVICE) as? WifiP2pManager
    }
    private var wifiP2pChannel: WifiP2pManager.Channel? = null
    private var p2pReceiver: BroadcastReceiver? = null
    private var localP2pServiceInfo: WifiP2pDnsSdServiceInfo? = null
    private var p2pServiceRequest: WifiP2pDnsSdServiceRequest? = null
    private val p2pConnectLastAttemptMs = ConcurrentHashMap<String, Long>()
    private val intentFilter = IntentFilter().apply {
        addAction(WifiP2pManager.WIFI_P2P_STATE_CHANGED_ACTION)
        addAction(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION)
        addAction(WifiP2pManager.WIFI_P2P_THIS_DEVICE_CHANGED_ACTION)
    }

    private var serverSocket: ServerSocket? = null
    private val tcpSocketsByRoute = ConcurrentHashMap<String, Socket>()
    private val p2pScope = CoroutineScope(Dispatchers.IO + SupervisorJob())

    // --- Radio Mesh Preferences & Status ---
    private val meshPrefs = context.getSharedPreferences("ada_mesh", Context.MODE_PRIVATE)
    @Volatile
    var isCodedPhyEnabled: Boolean = meshPrefs.getBoolean("mesh_coded_phy_enabled", true)
        private set
    @Volatile
    var isWifiAwareEnabled: Boolean = meshPrefs.getBoolean("mesh_wifi_aware_enabled", true)
        private set
    @Volatile
    var isDtnRelayEnabled: Boolean = meshPrefs.getBoolean("mesh_dtn_relay_enabled", true)
        private set

    data class MeshRadioCapabilities(
        val isBleSupported: Boolean,
        val isBleCodedPhySupported: Boolean,
        val isL2capCoCSupported: Boolean,
        val isWifiAwareSupported: Boolean,
        val isWifiDirectSupported: Boolean,
        val detectedSidelinkInterface: String?,
        val isSidelinkTelemetryOnly: Boolean = true,
    )

    data class MeshRadioStatus(
        val isMeshRunning: Boolean,
        val isCodedPhyActive: Boolean,
        val isWifiAwareActive: Boolean,
        val isWifiDirectActive: Boolean,
        val isNanDatapathActive: Boolean,
        val batteryTier: BatteryTier,
        val blePeerCount: Int,
        val wifiAwarePeerCount: Int,
        val wifiDirectPeerCount: Int,
        val totalPeerCount: Int,
        val capabilities: MeshRadioCapabilities,
    )

    fun setCodedPhyEnabled(enabled: Boolean) {
        if (isCodedPhyEnabled == enabled) return
        isCodedPhyEnabled = enabled
        meshPrefs.edit().putBoolean("mesh_coded_phy_enabled", enabled).apply()
        if (isRunning) {
            if (enabled) startBleCodedPhy() else stopBleCodedPhy()
        }
    }

    fun setWifiAwareEnabled(enabled: Boolean) {
        if (isWifiAwareEnabled == enabled) return
        isWifiAwareEnabled = enabled
        meshPrefs.edit().putBoolean("mesh_wifi_aware_enabled", enabled).apply()
        if (isRunning) {
            if (enabled) startWifiAwareNan() else stopWifiAwareNan()
        }
    }

    fun setDtnRelayEnabled(enabled: Boolean) {
        isDtnRelayEnabled = enabled
        meshPrefs.edit().putBoolean("mesh_dtn_relay_enabled", enabled).apply()
        activeCore()?.meshRadioSetDtnRelayEnabled(enabled)
        Log.i(TAG, "DTN / multi-hop relay set to $enabled")
    }

    fun applyBatteryTier(tier: BatteryTier) {
        if (currentBatteryTier == tier) return
        currentBatteryTier = tier
        if (!isRunning) return
        try {
            // Re-tune active BLE scan aggressiveness for Eco/Critical tiers while keeping passive RX alive
            stopScanningOnly()
            if (tier != BatteryTier.CRITICAL) {
                startScanning()
            } else {
                Log.i(TAG, "Battery CRITICAL: paused active BLE scan; keeping passive RX & GATT/NAN open")
            }
        } catch (e: SecurityException) {
            Log.w(TAG, "Battery tier scan update skipped: ${e.message}")
        }
    }

    fun getCapabilities(): MeshRadioCapabilities {
        val adapter = bluetoothAdapter
        val pm = context.packageManager
        val isBleSupported = pm.hasSystemFeature(android.content.pm.PackageManager.FEATURE_BLUETOOTH_LE)
        val isBleCoded = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && (adapter?.isLeCodedPhySupported == true)
        val isL2capCoC = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q
        val isWifiAware = Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            pm.hasSystemFeature(android.content.pm.PackageManager.FEATURE_WIFI_AWARE) &&
            wifiAwareManager?.isAvailable == true
        val isWifiDirect = pm.hasSystemFeature(android.content.pm.PackageManager.FEATURE_WIFI_DIRECT)
        return MeshRadioCapabilities(
            isBleSupported = isBleSupported,
            isBleCodedPhySupported = isBleCoded,
            isL2capCoCSupported = isL2capCoC,
            isWifiAwareSupported = isWifiAware,
            isWifiDirectSupported = isWifiDirect,
            detectedSidelinkInterface = detectedSidelinkInterface,
            isSidelinkTelemetryOnly = true,
        )
    }

    fun getStatus(): MeshRadioStatus {
        syncAuthenticatedRoutesFromCore()
        val blePeers = connectedClients.size + l2capSockets.size
        val nanPeers = nanPeersByRoute.size
        val p2pPeers = tcpSocketsByRoute.size
        return MeshRadioStatus(
            isMeshRunning = isRunning,
            isCodedPhyActive = isCodedPhyActive,
            isWifiAwareActive = wifiAwareSession != null,
            isWifiDirectActive = isWifiDirectActive,
            isNanDatapathActive = isNanDatapathActive,
            batteryTier = currentBatteryTier,
            blePeerCount = blePeers,
            wifiAwarePeerCount = nanPeers,
            wifiDirectPeerCount = p2pPeers,
            totalPeerCount = peerRouteMap.size,
            capabilities = getCapabilities(),
        )
    }

    private fun updateCore(core: AdaCore?) {
        coreRef = core
        core?.meshRadioSetDtnRelayEnabled(isDtnRelayEnabled)
    }

    private fun activeCore(): AdaCore? = AdaCoreHolder.instance ?: coreRef

    fun start() {
        if (isRunning) return
        Log.d(TAG, "Starting hardened LocalMeshManager (BLE Coded PHY, Wi-Fi Aware NAN + Datapath, Wi-Fi Direct DNS-SD)")
        isRunning = true
        activeCore()?.meshRadioSetDtnRelayEnabled(isDtnRelayEnabled)

        try {
            if (isCodedPhyEnabled) {
                startBleCodedPhy()
            }
            startGattServer()
            startAdvertising()
            if (currentBatteryTier != BatteryTier.CRITICAL) {
                startScanning()
            }
            if (isWifiAwareEnabled) {
                startWifiAwareNan()
            }
            startWifiDirect()
            startSidelinkTelemetryMonitoring()
        } catch (e: SecurityException) {
            Log.e(TAG, "Missing Bluetooth/Wifi permissions", e)
        }
    }

    fun stop() {
        Log.d(TAG, "Stopping LocalMeshManager")
        isRunning = false
        try {
            stopScanning()
            stopAdvertising()
            stopGattServer()
            stopBleCodedPhy()
            stopWifiAwareNan()
            stopWifiDirect()
            stopSidelinkTelemetryMonitoring()
        } catch (e: Exception) {
            Log.e(TAG, "Error stopping LocalMeshManager", e)
        }
        clearAllRouteState()
    }

    /**
     * Broadcasts a fresh Ed25519-signed rotating `BeaconV2` over all open local radio links.
     * Called periodically by `MeshRadioForegroundService` according to the Battery Governor.
     */
    fun broadcastSignedBeacon() {
        if (!isRunning) return
        val beacon = activeCore()?.meshRadioGenerateBeacon() ?: return
        if (beacon.isEmpty()) return

        // 1. Wi-Fi Aware NAN discovery peers (atomic datagram <= 240B; BeaconV2 is 111B)
        nanPeersByRoute.forEach { (routeId, peerHandle) ->
            val session = if (nanPeerIsPublisher[routeId] == true) nanPublishSession else nanSubscribeSession
            runCatching {
                (session ?: nanPublishSession ?: nanSubscribeSession)?.sendMessage(peerHandle, 1, beacon)
            }
        }

        val framed = MeshFrameCodec.encodePayload(beacon)

        // 2. Active L2CAP CoC sockets
        l2capSockets.keys.forEach { routeId ->
            writeL2capFrame(routeId, framed)
        }

        // 3. Connected BLE GATT clients
        connectedClients.values.forEach { gatt ->
            runCatching { enqueueBleFrame(gatt, framed) }
        }

        // 4. Connected Wi-Fi Direct TCP sockets
        p2pScope.launch {
            tcpSocketsByRoute.forEach { (routeId, socket) ->
                runCatching { writeTcpFrame(socket, framed, "signed BeaconV2") }
                    .onFailure { closeTcpRoute(routeId, socket) }
            }
        }
    }

    /**
     * Synchronizes `peerRouteMap` strictly from Rust's cryptographically authenticated route table
     * (`meshRadioListRoutesJson()`). Unauthenticated handshakes can NEVER inject or overwrite entries.
     */
    private fun syncAuthenticatedRoutesFromCore() {
        val json = activeCore()?.meshRadioListRoutesJson() ?: return
        runCatching {
            val arr = JSONArray(json)
            val freshRoutes = HashMap<String, String>(arr.length())
            val freshTransports = HashMap<String, Int>(arr.length())
            for (i in 0 until arr.length()) {
                val obj = arr.optJSONObject(i) ?: continue
                val peerId = obj.optString("peer_id", "")
                val hwAddr = obj.optString("hw_addr", "")
                val transport = obj.optInt("transport", TRANSPORT_BLE_CODED)
                if (peerId.isNotBlank() && hwAddr.isNotBlank()) {
                    // Prefer higher-bandwidth transport (NAN > LAN/Wi-Fi Direct > BLE) if peer has multiple routes
                    val prevTransport = freshTransports[peerId]
                    if (prevTransport == null || transportPriority(transport) > transportPriority(prevTransport)) {
                        freshRoutes[peerId] = hwAddr
                        freshTransports[peerId] = transport
                    }
                }
            }
            synchronized(routeStateLock) {
                peerRouteMap.clear()
                peerRouteMap.putAll(freshRoutes)
                peerTransportMap.clear()
                peerTransportMap.putAll(freshTransports)
            }
        }.onFailure {
            Log.d(TAG, "syncAuthenticatedRoutesFromCore parse error: ${it.message}")
        }
    }

    private fun transportPriority(transport: Int): Int = when (transport) {
        TRANSPORT_WIFI_AWARE -> 3
        TRANSPORT_LAN_MULTICAST -> 2
        TRANSPORT_BLE_CODED -> 1
        else -> 0
    }

    private fun clearRoute(routeId: String): String? {
        synchronized(routeStateLock) {
            routeDecoders.remove(routeId)
            val disconnectedPeer = peerRouteMap.entries.find { it.value == routeId }?.key
            if (disconnectedPeer != null) {
                peerRouteMap.remove(disconnectedPeer)
                peerTransportMap.remove(disconnectedPeer)
            }
            bleMtuByRoute.remove(routeId)
            synchronized(bleWriteLock) {
                bleWriteQueues.remove(routeId)
                bleWriteInFlight.remove(routeId)
            }
            return disconnectedPeer
        }
    }

    private fun clearAllRouteState() {
        synchronized(routeStateLock) {
            routeDecoders.clear()
            peerRouteMap.clear()
            peerTransportMap.clear()
        }
        bleMtuByRoute.clear()
        synchronized(bleWriteLock) {
            bleWriteQueues.clear()
            bleWriteInFlight.clear()
        }
    }

    private fun decodeStreamFrames(routeId: String, bytes: ByteArray): List<MeshFrameCodec.MeshFrame> {
        synchronized(routeStateLock) {
            return routeDecoders.getOrPut(routeId) { MeshFrameCodec.Decoder() }.append(bytes)
        }
    }

    private fun routeBleChunkSize(routeId: String): Int =
        ((bleMtuByRoute[routeId] ?: DEFAULT_BLE_MTU) - GATT_WRITE_OVERHEAD).coerceAtLeast(1)

    private fun enqueueBleFrame(gatt: BluetoothGatt, frame: ByteArray) {
        val routeId = gatt.device.address
        val chunks = MeshFrameCodec.chunk(frame, routeBleChunkSize(routeId))
        val shouldKick = synchronized(bleWriteLock) {
            val queue = bleWriteQueues.getOrPut(routeId) { java.util.ArrayDeque() }
            chunks.forEach(queue::addLast)
            bleWriteInFlight.add(routeId)
        }
        if (shouldKick) {
            writeNextBleChunk(gatt)
        }
    }

    private fun writeNextBleChunk(gatt: BluetoothGatt) {
        val routeId = gatt.device.address
        val chunk = synchronized(bleWriteLock) {
            val queue = bleWriteQueues[routeId]
            if (queue == null || queue.isEmpty()) {
                bleWriteInFlight.remove(routeId)
                null
            } else {
                queue.removeFirst()
            }
        } ?: return

        try {
            val characteristic = gatt.getService(SERVICE_UUID)?.getCharacteristic(WRITE_CHAR_UUID)
            if (characteristic == null) {
                failBleWrites(routeId, "BLE write characteristic unavailable")
                return
            }

            val started = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                @Suppress("DEPRECATION")
                gatt.writeCharacteristic(characteristic, chunk, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) ==
                    android.bluetooth.BluetoothStatusCodes.SUCCESS
            } else {
                @Suppress("DEPRECATION")
                characteristic.value = chunk
                @Suppress("DEPRECATION")
                characteristic.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
                @Suppress("DEPRECATION")
                gatt.writeCharacteristic(characteristic)
            }
            if (!started) {
                failBleWrites(routeId, "BLE writeCharacteristic returned false")
            }
        } catch (e: SecurityException) {
            failBleWrites(routeId, "BLE write failed for $routeId", e)
        }
    }

    private fun failBleWrites(routeId: String, message: String, error: Throwable? = null) {
        if (error != null) Log.e(TAG, message, error) else Log.e(TAG, message)
        synchronized(bleWriteLock) {
            bleWriteQueues.remove(routeId)
            bleWriteInFlight.remove(routeId)
        }
    }

    private fun writeTcpFrame(socket: Socket, frame: ByteArray, label: String) {
        val lock = socketWriteLocks.getOrPut(socket) { Any() }
        synchronized(lock) {
            val out = socket.getOutputStream()
            out.write(frame)
            out.flush()
        }
        Log.d(TAG, "Sent $label to ${socket.inetAddress?.hostAddress}")
    }

    private fun closeTcpRoute(routeId: String, socket: Socket) {
        tcpSocketsByRoute.remove(routeId, socket)
        socketWriteLocks.remove(socket)
        runCatching { socket.close() }
        val peer = clearRoute(routeId)
        if (peer != null) {
            activeCore()?.meshPeerDisconnected(peer)
        }
    }

    /**
     * Single-decoder entry point for stream transports (BLE GATT, BLE L2CAP CoC, Wi-Fi Direct TCP,
     * Wi-Fi Aware NAN Datapath TCP). Decodes `MeshFrameCodec` ONCE and feeds each extracted
     * `CompactFrame` directly into `onReceivedRadioBytes()` (zero double decoding!).
     */
    private fun onReceivedStreamBytes(transportKind: Int, routeId: String, rssi: Int, streamBytes: ByteArray) {
        val frames = decodeStreamFrames(routeId, streamBytes)
        for (frame in frames) {
            if (frame.payload.isNotEmpty()) {
                onReceivedRadioBytes(transportKind, routeId, rssi, frame.payload)
            }
        }
    }

    /**
     * Single authoritative handler for decoded `CompactFrame` packets from ALL radio transports.
     *
     * Never invokes `MeshFrameCodec` again (eliminates double decoder bug).
     * Distinguishes `Ack` replies (sent back ONLY to incoming `routeId`) from multi-hop `Forward`
     * packets (forwarded ONLY when `isDtnRelayEnabled == true` to other authenticated routes).
     */
    fun onReceivedRadioBytes(transportKind: Int, routeId: String, rssi: Int, bytes: ByteArray) {
        if (bytes.isEmpty()) return
        val core = activeCore() ?: return

        val incomingType = bytes[0].toInt() and 0x0F
        val responseBytes = core.meshRadioProcessFrame(bytes, transportKind, routeId, rssi)

        if (incomingType == FRAME_TYPE_BEACON) {
            syncAuthenticatedRoutesFromCore()
        }

        if (responseBytes == null || responseBytes.isEmpty()) return

        val respType = responseBytes[0].toInt() and 0x0F
        if (respType == FRAME_TYPE_ACK) {
            sendCompactFrameOnRoute(transportKind, routeId, responseBytes)
        } else if (isDtnRelayEnabled && (respType == FRAME_TYPE_DATA_CONFIRM || respType == FRAME_TYPE_DATA_NONCONF)) {
            // Epidemic multi-hop forwarding with random jitter (50..200ms) excluding incoming route
            p2pScope.launch {
                delay(Random.nextLong(50L, 201L))
                forwardCompactFrameToOtherRoutes(excludeRouteId = routeId, frameBytes = responseBytes)
            }
        }
    }

    private fun sendCompactFrameOnRoute(transportKind: Int, routeId: String, compactFrame: ByteArray) {
        when (transportKind) {
            TRANSPORT_WIFI_AWARE -> {
                val datapath = nanDatapathSockets[routeId]
                if (datapath != null && !datapath.isClosed) {
                    p2pScope.launch {
                        runCatching { writeTcpFrame(datapath, MeshFrameCodec.encodePayload(compactFrame), "NAN Datapath frame") }
                    }
                    return
                }
                val peerHandle = nanPeersByRoute[routeId] ?: return
                if (compactFrame.size <= NAN_DISCOVERY_MAX_FRAME_BYTES) {
                    val session = if (nanPeerIsPublisher[routeId] == true) nanPublishSession else nanSubscribeSession
                    runCatching {
                        (session ?: nanPublishSession ?: nanSubscribeSession)?.sendMessage(peerHandle, 0, compactFrame)
                    }
                }
            }
            TRANSPORT_BLE_CODED -> {
                val framed = MeshFrameCodec.encodePayload(compactFrame)
                if (l2capSockets.containsKey(routeId)) {
                    writeL2capFrame(routeId, framed)
                } else {
                    connectedClients[routeId]?.let { gatt ->
                        runCatching { enqueueBleFrame(gatt, framed) }
                    }
                }
            }
            TRANSPORT_LAN_MULTICAST -> {
                val socket = tcpSocketsByRoute[routeId] ?: return
                val framed = MeshFrameCodec.encodePayload(compactFrame)
                p2pScope.launch {
                    runCatching { writeTcpFrame(socket, framed, "Wi-Fi Direct frame") }
                        .onFailure { closeTcpRoute(routeId, socket) }
                }
            }
        }
    }

    private fun forwardCompactFrameToOtherRoutes(excludeRouteId: String, frameBytes: ByteArray) {
        syncAuthenticatedRoutesFromCore()
        val uniqueTargets = HashSet<Pair<Int, String>>()
        peerRouteMap.forEach { (peerId, routeId) ->
            if (routeId != excludeRouteId) {
                val transport = peerTransportMap[peerId] ?: TRANSPORT_BLE_CODED
                uniqueTargets.add(transport to routeId)
            }
        }
        uniqueTargets.forEach { (transport, routeId) ->
            sendCompactFrameOnRoute(transport, routeId, frameBytes)
        }
    }

    // =========================================================================
    // 1. BLE CODED PHY (Long Range S=8) + L2CAP Connection-Oriented Channels
    // =========================================================================

    private fun startBleCodedPhy() {
        val adapter = bluetoothAdapter ?: return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q || !adapter.isLeCodedPhySupported) {
            Log.d(TAG, "BLE Coded PHY / L2CAP not supported on this device. Using legacy GATT fallback.")
            return
        }

        try {
            val server = adapter.listenUsingInsecureL2capChannel()
            l2capServerSocket = server
            allocatedPsm = server.psm
            isCodedPhyActive = true
            Log.i(TAG, "BLE L2CAP CoC Server started on PSM=0x${Integer.toHexString(allocatedPsm)}")

            p2pScope.launch {
                while (isRunning) {
                    val socket = runCatching { server.accept() }.getOrNull() ?: break
                    handleL2capSocket(socket)
                }
            }

            val advertiser = adapter.bluetoothLeAdvertiser
            if (advertiser != null) {
                val params = AdvertisingSetParameters.Builder()
                    .setLegacyMode(false)
                    .setConnectable(true)
                    .setInterval(AdvertisingSetParameters.INTERVAL_MEDIUM)
                    .setTxPowerLevel(AdvertisingSetParameters.TX_POWER_HIGH)
                    .setPrimaryPhy(BluetoothDevice.PHY_LE_CODED)
                    .setSecondaryPhy(BluetoothDevice.PHY_LE_CODED)
                    .build()

                val psmBytes = ByteBuffer.allocate(2).putShort(allocatedPsm.toShort()).array()
                val advData = AdvertiseData.Builder()
                    .addServiceUuid(ParcelUuid(SERVICE_UUID))
                    .addServiceData(ParcelUuid(SERVICE_UUID), psmBytes)
                    .setIncludeDeviceName(false)
                    .build()

                val cb = object : AdvertisingSetCallback() {
                    override fun onAdvertisingSetStarted(advertisingSet: AdvertisingSet?, txPower: Int, status: Int) {
                        Log.d(TAG, "BLE Coded PHY Extended Advertising started with status=$status")
                    }
                }
                codedAdvCallback = cb
                advertiser.startAdvertisingSet(params, advData, null, null, null, cb)
            }

            val scanner = adapter.bluetoothLeScanner
            if (scanner != null && currentBatteryTier != BatteryTier.CRITICAL) {
                val scanFilter = ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE_UUID)).build()
                val scanMode = if (currentBatteryTier == BatteryTier.ECO) {
                    ScanSettings.SCAN_MODE_LOW_POWER
                } else {
                    ScanSettings.SCAN_MODE_BALANCED
                }
                val scanSettings = ScanSettings.Builder()
                    .setLegacy(false)
                    .setPhy(BluetoothDevice.PHY_LE_CODED)
                    .setScanMode(scanMode)
                    .build()

                val cb = object : ScanCallback() {
                    override fun onScanResult(callbackType: Int, result: ScanResult) {
                        val serviceData = result.scanRecord?.getServiceData(ParcelUuid(SERVICE_UUID)) ?: return
                        if (serviceData.size >= 2) {
                            val remotePsm = ByteBuffer.wrap(serviceData).short.toInt() and 0xFFFF
                            connectBleCodedL2cap(result.device, remotePsm, result.rssi)
                        }
                    }
                }
                codedScanCallback = cb
                scanner.startScan(listOf(scanFilter), scanSettings, cb)
            }
        } catch (e: Exception) {
            Log.w(TAG, "Failed starting BLE Coded PHY / L2CAP CoC: ${e.message}")
        }
    }

    private fun stopBleCodedPhy() {
        isCodedPhyActive = false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            codedAdvCallback?.let { cb ->
                runCatching { bluetoothAdapter?.bluetoothLeAdvertiser?.stopAdvertisingSet(cb) }
            }
        }
        codedAdvCallback = null
        codedScanCallback?.let { cb ->
            runCatching { bluetoothAdapter?.bluetoothLeScanner?.stopScan(cb) }
        }
        codedScanCallback = null
        runCatching { l2capServerSocket?.close() }
        l2capServerSocket = null
        l2capSockets.values.forEach { runCatching { it.close() } }
        l2capSockets.clear()
        l2capWriteLocks.clear()
    }

    private fun connectBleCodedL2cap(device: BluetoothDevice, psm: Int, rssi: Int) {
        val routeId = device.address
        if (l2capSockets.containsKey(routeId)) return

        p2pScope.launch {
            runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    device.connectGatt(context, false, object : BluetoothGattCallback() {
                        override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
                            if (newState == BluetoothProfile.STATE_CONNECTED) {
                                gatt.setPreferredPhy(
                                    BluetoothDevice.PHY_LE_CODED_MASK,
                                    BluetoothDevice.PHY_LE_CODED_MASK,
                                    BluetoothDevice.PHY_OPTION_S8,
                                )
                            }
                        }
                    }, BluetoothDevice.TRANSPORT_LE, BluetoothDevice.PHY_LE_CODED_MASK)
                }

                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    val socket = device.createInsecureL2capChannel(psm)
                    socket.connect()
                    handleL2capSocket(socket, rssi.toByte())
                }
            }.onFailure {
                Log.d(TAG, "L2CAP connection failed for $routeId: ${it.message}")
            }
        }
    }

    private fun handleL2capSocket(socket: BluetoothSocket, initialRssi: Byte = -85) {
        val routeId = socket.remoteDevice.address
        l2capSockets[routeId] = socket
        l2capWriteLocks[routeId] = Any()
        Log.i(TAG, "Active L2CAP CoC channel established with $routeId")

        // Send Ed25519-signed BeaconV2 framed via MeshFrameCodec (single stream decoder!)
        val beacon = activeCore()?.meshRadioGenerateBeacon()
        if (beacon != null) {
            writeL2capFrame(routeId, MeshFrameCodec.encodePayload(beacon))
        }

        p2pScope.launch {
            val input = socket.inputStream
            val buffer = ByteArray(2048)
            try {
                while (isRunning && socket.isConnected) {
                    val read = input.read(buffer)
                    if (read <= 0) break
                    val chunk = buffer.copyOfRange(0, read)
                    onReceivedStreamBytes(TRANSPORT_BLE_CODED, routeId, initialRssi.toInt(), chunk)
                }
            } catch (e: Exception) {
                Log.d(TAG, "L2CAP read loop terminated for $routeId: ${e.message}")
            } finally {
                l2capSockets.remove(routeId)
                l2capWriteLocks.remove(routeId)
                val peer = clearRoute(routeId)
                if (peer != null) {
                    activeCore()?.meshPeerDisconnected(peer)
                }
                runCatching { socket.close() }
            }
        }
    }

    private fun writeL2capFrame(routeId: String, frame: ByteArray): Boolean {
        val socket = l2capSockets[routeId] ?: return false
        val lock = l2capWriteLocks[routeId] ?: return false
        return try {
            synchronized(lock) {
                val out = socket.outputStream
                out.write(frame)
                out.flush()
            }
            true
        } catch (e: Exception) {
            Log.w(TAG, "Failed writing L2CAP frame to $routeId: ${e.message}")
            false
        }
    }

    // =========================================================================
    // 2. WI-FI AWARE (NAN) — Discovery + Auto-Upgraded High-Speed NAN Datapath
    // =========================================================================

    private fun startWifiAwareNan() {
        val manager = wifiAwareManager ?: return
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O || !manager.isAvailable) {
            Log.d(TAG, "Wi-Fi Aware (NAN) is not available on this device")
            return
        }

        try {
            manager.attach(object : AttachCallback() {
                override fun onAttached(session: WifiAwareSession) {
                    wifiAwareSession = session
                    Log.i(TAG, "Wi-Fi Aware NAN session attached successfully")

                    val pubConfig = PublishConfig.Builder()
                        .setServiceName(NAN_SERVICE_NAME)
                        .setPublishType(PublishConfig.PUBLISH_TYPE_UNSOLICITED)
                        .build()

                    session.publish(pubConfig, object : DiscoverySessionCallback() {
                        override fun onPublishStarted(publishSession: PublishDiscoverySession) {
                            nanPublishSession = publishSession
                            Log.d(TAG, "Wi-Fi Aware Publish started: $NAN_SERVICE_NAME")
                        }

                        override fun onMessageReceived(peerHandle: PeerHandle, message: ByteArray) {
                            val routeId = "nan_${peerHandle.hashCode()}"
                            nanPeersByRoute[routeId] = peerHandle
                            nanPeerIsPublisher[routeId] = true
                            onReceivedRadioBytes(TRANSPORT_WIFI_AWARE, routeId, -65, message)
                        }
                    }, null)

                    val subConfig = SubscribeConfig.Builder()
                        .setServiceName(NAN_SERVICE_NAME)
                        .setSubscribeType(SubscribeConfig.SUBSCRIBE_TYPE_PASSIVE)
                        .build()

                    session.subscribe(subConfig, object : DiscoverySessionCallback() {
                        override fun onSubscribeStarted(subscribeSession: SubscribeDiscoverySession) {
                            nanSubscribeSession = subscribeSession
                            Log.d(TAG, "Wi-Fi Aware Subscribe started: $NAN_SERVICE_NAME")
                        }

                        override fun onServiceDiscovered(
                            peerHandle: PeerHandle,
                            serviceSpecificInfo: ByteArray?,
                            matchFilter: List<ByteArray>?,
                        ) {
                            val routeId = "nan_${peerHandle.hashCode()}"
                            nanPeersByRoute[routeId] = peerHandle
                            nanPeerIsPublisher[routeId] = false
                            Log.d(TAG, "Wi-Fi Aware Peer discovered: $routeId")

                            val beacon = activeCore()?.meshRadioGenerateBeacon()
                            if (beacon != null && beacon.size <= NAN_DISCOVERY_MAX_FRAME_BYTES) {
                                nanSubscribeSession?.sendMessage(peerHandle, 1, beacon)
                            }
                        }

                        override fun onMessageReceived(peerHandle: PeerHandle, message: ByteArray) {
                            val routeId = "nan_${peerHandle.hashCode()}"
                            nanPeersByRoute[routeId] = peerHandle
                            nanPeerIsPublisher[routeId] = false
                            onReceivedRadioBytes(TRANSPORT_WIFI_AWARE, routeId, -65, message)
                        }
                    }, null)
                }

                override fun onAttachFailed() {
                    Log.w(TAG, "Wi-Fi Aware attach failed")
                }
            }, null)
        } catch (e: Exception) {
            Log.w(TAG, "Wi-Fi Aware startup error: ${e.message}")
        }
    }

    /**
     * Automatically upgrades a Wi-Fi Aware peer link to a high-speed NAN Datapath TCP socket
     * (Android 10+ / API 29+) for files / payloads exceeding `NAN_DATAPATH_THRESHOLD_BYTES` (50 KB)
     * or exceeding NAN discovery message ceiling (240B).
     */
    private fun sendViaNanDatapath(routeId: String, peerHandle: PeerHandle, framedPayloads: List<ByteArray>): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
        val cm = connectivityManager ?: return false

        val existingSocket = nanDatapathSockets[routeId]
        if (existingSocket != null && !existingSocket.isClosed && existingSocket.isConnected) {
            p2pScope.launch {
                for (frame in framedPayloads) {
                    runCatching { writeTcpFrame(existingSocket, frame, "NAN Datapath payload") }
                        .onFailure {
                            nanDatapathSockets.remove(routeId, existingSocket)
                            runCatching { existingSocket.close() }
                            return@launch
                        }
                }
            }
            return true
        }

        val queue = nanPendingDatapathPayloads.getOrPut(routeId) { java.util.concurrent.ConcurrentLinkedQueue() }
        framedPayloads.forEach { queue.add(it) }

        if (nanNetworkCallbacks.containsKey(routeId)) {
            return true // Datapath negotiation already in flight
        }

        val isPublisher = nanPeerIsPublisher[routeId] == true
        val discoverySession: DiscoverySession = (if (isPublisher) nanPublishSession else nanSubscribeSession)
            ?: nanPublishSession
            ?: nanSubscribeSession
            ?: return false

        return try {
            var localServer: ServerSocket? = null
            val specifierBuilder = WifiAwareNetworkSpecifier.Builder(discoverySession, peerHandle)
            if (isPublisher) {
                val ss = ServerSocket(0)
                localServer = ss
                nanDatapathServers.add(ss)
                specifierBuilder.setPort(ss.localPort)
                p2pScope.launch {
                    try {
                        val client = ss.accept()
                        attachNanDatapathSocket(routeId, client)
                    } catch (e: Exception) {
                        Log.d(TAG, "NAN Datapath server accept ended for $routeId: ${e.message}")
                    }
                }
            }

            val request = NetworkRequest.Builder()
                .addTransportType(NetworkCapabilities.TRANSPORT_WIFI_AWARE)
                .setNetworkSpecifier(specifierBuilder.build())
                .build()

            val callback = object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {
                    if (isPublisher) return
                    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
                    val info = networkCapabilities.transportInfo as? WifiAwareNetworkInfo ?: return
                    val peerIpv6 = info.peerIpv6Addr ?: return
                    val peerPort = info.port
                    if (peerPort <= 0 || nanDatapathSockets.containsKey(routeId)) return

                    p2pScope.launch {
                        runCatching {
                            val socket = network.socketFactory.createSocket(peerIpv6, peerPort)
                            attachNanDatapathSocket(routeId, socket)
                        }.onFailure {
                            Log.w(TAG, "NAN Datapath client connect failed for $routeId: ${it.message}")
                        }
                    }
                }

                override fun onLost(network: Network) {
                    nanDatapathSockets.remove(routeId)?.let { runCatching { it.close() } }
                    nanNetworkCallbacks.remove(routeId)
                    localServer?.let { runCatching { it.close() }; nanDatapathServers.remove(it) }
                }
            }

            nanNetworkCallbacks[routeId] = callback
            cm.requestNetwork(request, callback)
            Log.i(TAG, "Auto-upgrading Wi-Fi Aware link $routeId to high-speed NAN Datapath (publisher=$isPublisher)")
            true
        } catch (e: Exception) {
            Log.w(TAG, "NAN Datapath setup failed for $routeId: ${e.message}")
            false
        }
    }

    private fun attachNanDatapathSocket(routeId: String, socket: Socket) {
        nanDatapathSockets[routeId] = socket
        socketWriteLocks[socket] = Any()
        Log.i(TAG, "Wi-Fi Aware NAN Datapath established for $routeId")

        // Flush any queued payloads waiting for datapath establishment
        p2pScope.launch {
            val pending = nanPendingDatapathPayloads[routeId]
            while (pending != null && isRunning && !socket.isClosed) {
                val frame = pending.poll() ?: break
                try {
                    writeTcpFrame(socket, frame, "NAN Datapath queued payload")
                } catch (_: Exception) {
                    break
                }
            }
        }

        // Read stream with single MeshFrameCodec.Decoder
        p2pScope.launch {
            val input = socket.getInputStream()
            val buffer = ByteArray(8192)
            try {
                while (isRunning && !socket.isClosed) {
                    val len = input.read(buffer)
                    if (len <= 0) break
                    val chunk = buffer.copyOfRange(0, len)
                    onReceivedStreamBytes(TRANSPORT_WIFI_AWARE, routeId, -55, chunk)
                }
            } catch (e: Exception) {
                Log.d(TAG, "NAN Datapath read ended for $routeId: ${e.message}")
            } finally {
                nanDatapathSockets.remove(routeId, socket)
                socketWriteLocks.remove(socket)
                runCatching { socket.close() }
            }
        }
    }

    private fun stopWifiAwareNan() {
        nanNetworkCallbacks.values.forEach { cb ->
            runCatching { connectivityManager?.unregisterNetworkCallback(cb) }
        }
        nanNetworkCallbacks.clear()
        nanDatapathSockets.values.forEach { s ->
            socketWriteLocks.remove(s)
            runCatching { s.close() }
        }
        nanDatapathSockets.clear()
        nanDatapathServers.forEach { runCatching { it.close() } }
        nanDatapathServers.clear()
        nanPendingDatapathPayloads.clear()

        runCatching { nanPublishSession?.close() }
        runCatching { nanSubscribeSession?.close() }
        runCatching { wifiAwareSession?.close() }
        nanPublishSession = null
        nanSubscribeSession = null
        wifiAwareSession = null
        nanPeersByRoute.clear()
        nanPeerIsPublisher.clear()
    }

    // =========================================================================
    // 3. 5G SIDELINK (PC5 / ProSe) — TELEMETRY-ONLY PASSIVE MONITORING
    // =========================================================================

    /**
     * Passive hardware/interface telemetry ONLY.
     * Commercial Android handsets restrict 3GPP PC5 modem TX/RX to privileged carrier HALs;
     * no socket is bound and no data is transmitted over PC5 interfaces.
     */
    private fun startSidelinkTelemetryMonitoring() {
        sidelinkMonitorJob = p2pScope.launch {
            val sidelinkPrefixes = listOf("rmnet_data_pc5", "cv2x", "prose", "sl0")
            while (isActive && isRunning) {
                try {
                    val interfaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
                    var found: String? = null
                    for (netIf in interfaces) {
                        if (netIf.isUp && sidelinkPrefixes.any { netIf.name.startsWith(it) }) {
                            val ipv6 = netIf.inetAddresses.toList()
                                .filterIsInstance<Inet6Address>()
                                .firstOrNull { it.isLinkLocalAddress }
                            if (ipv6 != null) {
                                found = "${netIf.name}:${ipv6.hostAddress ?: ""}"
                                break
                            }
                        }
                    }
                    detectedSidelinkInterface = found
                } catch (e: Exception) {
                    Log.d(TAG, "Sidelink telemetry tick: ${e.message}")
                }
                delay(30_000)
            }
        }
    }

    private fun stopSidelinkTelemetryMonitoring() {
        sidelinkMonitorJob?.cancel()
        sidelinkMonitorJob = null
        detectedSidelinkInterface = null
    }

    // =========================================================================
    // 4. LEGACY BLE GATT (Fallback when Coded PHY / L2CAP CoC unavailable)
    // =========================================================================

    @Throws(SecurityException::class)
    private fun startGattServer() {
        if (bluetoothAdapter == null) return
        Log.d(TAG, "Starting GATT Server")

        gattServer = bluetoothManager.openGattServer(context, gattServerCallback)

        val service = BluetoothGattService(SERVICE_UUID, BluetoothGattService.SERVICE_TYPE_PRIMARY)
        val writeChar = BluetoothGattCharacteristic(
            WRITE_CHAR_UUID,
            BluetoothGattCharacteristic.PROPERTY_WRITE or BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE,
            BluetoothGattCharacteristic.PERMISSION_WRITE,
        )
        service.addCharacteristic(writeChar)
        gattServer?.addService(service)
    }

    private val gattServerCallback = object : BluetoothGattServerCallback() {
        override fun onConnectionStateChange(device: BluetoothDevice, status: Int, newState: Int) {
            super.onConnectionStateChange(device, status, newState)
            Log.d(TAG, "GATT Server State MAC=${device.address} newState=$newState status=$status")
        }

        override fun onCharacteristicWriteRequest(
            device: BluetoothDevice,
            requestId: Int,
            characteristic: BluetoothGattCharacteristic,
            preparedWrite: Boolean,
            responseNeeded: Boolean,
            offset: Int,
            value: ByteArray?,
        ) {
            super.onCharacteristicWriteRequest(device, requestId, characteristic, preparedWrite, responseNeeded, offset, value)
            if (characteristic.uuid == WRITE_CHAR_UUID && value != null) {
                onReceivedStreamBytes(TRANSPORT_BLE_CODED, device.address, -80, value)
            }
            if (responseNeeded) {
                gattServer?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, offset, value)
            }
        }
    }

    @Throws(SecurityException::class)
    private fun stopGattServer() {
        gattServer?.close()
        gattServer = null
    }

    private val advertiseCallback = object : AdvertiseCallback() {
        override fun onStartSuccess(settingsInEffect: AdvertiseSettings?) {
            Log.d(TAG, "BLE Advertise Started successfully")
        }
        override fun onStartFailure(errorCode: Int) {
            Log.e(TAG, "BLE Advertise failed with error $errorCode")
        }
    }

    @Throws(SecurityException::class)
    private fun startAdvertising() {
        val advertiser = bluetoothAdapter?.bluetoothLeAdvertiser ?: return
        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_BALANCED)
            .setConnectable(true)
            .setTimeout(0)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .build()

        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .addServiceUuid(ParcelUuid(SERVICE_UUID))
            .build()

        advertiser.startAdvertising(settings, data, advertiseCallback)
    }

    @Throws(SecurityException::class)
    private fun stopAdvertising() {
        val advertiser = bluetoothAdapter?.bluetoothLeAdvertiser ?: return
        advertiser.stopAdvertising(advertiseCallback)
    }

    private val scanCallback = object : ScanCallback() {
        override fun onScanResult(callbackType: Int, result: ScanResult) {
            super.onScanResult(callbackType, result)
            val device = result.device
            if (!connectedClients.containsKey(device.address) && connectedClients.size < 8) {
                try {
                    val gatt = device.connectGatt(context, false, gattClientCallback)
                    connectedClients[device.address] = gatt
                } catch (e: SecurityException) {
                    Log.e(TAG, "Permission denied connecting to ${device.address}", e)
                }
            }
        }
    }

    private val gattClientCallback = object : BluetoothGattCallback() {
        override fun onConnectionStateChange(gatt: BluetoothGatt, status: Int, newState: Int) {
            super.onConnectionStateChange(gatt, status, newState)
            if (newState == BluetoothProfile.STATE_CONNECTED) {
                bleMtuByRoute[gatt.device.address] = DEFAULT_BLE_MTU
                runCatching { gatt.requestMtu(REQUESTED_BLE_MTU) }
                runCatching { gatt.discoverServices() }
            } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                connectedClients.remove(gatt.device.address)
                val disconnectedPeer = clearRoute(gatt.device.address)
                if (disconnectedPeer != null) {
                    activeCore()?.meshPeerDisconnected(disconnectedPeer)
                }
                runCatching { gatt.close() }
            }
        }

        override fun onMtuChanged(gatt: BluetoothGatt, mtu: Int, status: Int) {
            super.onMtuChanged(gatt, mtu, status)
            if (status == BluetoothGatt.GATT_SUCCESS) {
                bleMtuByRoute[gatt.device.address] = mtu
            }
        }

        override fun onServicesDiscovered(gatt: BluetoothGatt, status: Int) {
            super.onServicesDiscovered(gatt, status)
            if (status == BluetoothGatt.GATT_SUCCESS) {
                sendSignedBeaconViaBle(gatt)
            }
        }

        override fun onCharacteristicWrite(
            gatt: BluetoothGatt,
            characteristic: BluetoothGattCharacteristic,
            status: Int,
        ) {
            super.onCharacteristicWrite(gatt, characteristic, status)
            if (characteristic.uuid != WRITE_CHAR_UUID) return
            if (status == BluetoothGatt.GATT_SUCCESS) {
                writeNextBleChunk(gatt)
            } else {
                failBleWrites(gatt.device.address, "BLE chunk write failed with status=$status")
            }
        }
    }

    private fun sendSignedBeaconViaBle(gatt: BluetoothGatt) {
        val beacon = activeCore()?.meshRadioGenerateBeacon() ?: return
        val frame = MeshFrameCodec.encodePayload(beacon)
        runCatching { enqueueBleFrame(gatt, frame) }
    }

    private fun sendSignedBeaconViaTcp(socket: Socket) {
        p2pScope.launch {
            val beacon = activeCore()?.meshRadioGenerateBeacon() ?: return@launch
            val frame = MeshFrameCodec.encodePayload(beacon)
            runCatching { writeTcpFrame(socket, frame, "TCP signed BeaconV2") }
        }
    }

    @Throws(SecurityException::class)
    private fun startScanning() {
        val scanner = bluetoothAdapter?.bluetoothLeScanner ?: return
        val filters = listOf(ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE_UUID)).build())
        val scanMode = when (currentBatteryTier) {
            BatteryTier.ECO -> ScanSettings.SCAN_MODE_LOW_POWER
            else -> ScanSettings.SCAN_MODE_BALANCED
        }
        val settings = ScanSettings.Builder().setScanMode(scanMode).build()
        scanner.startScan(filters, settings, scanCallback)
    }

    private fun stopScanningOnly() {
        runCatching { bluetoothAdapter?.bluetoothLeScanner?.stopScan(scanCallback) }
    }

    @Throws(SecurityException::class)
    private fun stopScanning() {
        stopScanningOnly()
        connectedClients.values.forEach { runCatching { it.close() } }
        connectedClients.clear()
        clearAllRouteState()
    }

    // =========================================================================
    // 5. OUTGOING DISPATCH (STRICTLY AUTHENTICATED ROUTES ONLY — NO BROADCAST FANOUT)
    // =========================================================================

    /**
     * Called by AdaCoreViewModel when Rust emits `ADAEvent::SendViaLocalMesh`.
     *
     * Never broadcasts to unauthenticated or foreign clients. If `peerB64` has no verified
     * route in `peerRouteMap` (synced from Rust's Ed25519-verified `BeaconV2` table), the call
     * safely skips transmission while Rust's persistent DTN queue awaits the contact's beacon.
     * Automatically upgrades large payloads (> 50 KB or > 240B on NAN) to Wi-Fi Aware NAN Datapath.
     */
    fun sendBytes(peerB64: String, payload: ByteArray) {
        syncAuthenticatedRoutesFromCore()
        val targetRoute = peerRouteMap[peerB64]
        if (targetRoute == null) {
            Log.d(TAG, "No authenticated radio route for $peerB64 — skipping broadcast fanout (held in DTN queue)")
            return
        }

        val core = activeCore() ?: return
        val nanPeer = nanPeersByRoute[targetRoute]

        // 1. Wi-Fi Aware (NAN): auto-upgrade to high-speed NAN Datapath for >50 KB (or >240B)
        if (nanPeer != null) {
            val radioFrames = core.meshRadioPrepareFrames(peerB64, payload, TRANSPORT_WIFI_AWARE, true)
            if (radioFrames.isEmpty()) return

            val needsDatapath = payload.size > NAN_DATAPATH_THRESHOLD_BYTES ||
                radioFrames.any { it.size > NAN_DISCOVERY_MAX_FRAME_BYTES }

            if (needsDatapath) {
                val framed = radioFrames.map { MeshFrameCodec.encodePayload(it) }
                if (sendViaNanDatapath(targetRoute, nanPeer, framed)) {
                    return
                }
            } else {
                val session = if (nanPeerIsPublisher[targetRoute] == true) nanPublishSession else nanSubscribeSession
                val activeSession = session ?: nanPublishSession ?: nanSubscribeSession
                if (activeSession != null) {
                    for (f in radioFrames) {
                        activeSession.sendMessage(nanPeer, 0, f)
                    }
                    return
                }
            }
        }

        // 2. BLE Coded PHY via L2CAP CoC (bound to authenticated targetRoute only)
        if (l2capSockets.containsKey(targetRoute)) {
            val radioFrames = core.meshRadioPrepareFrames(peerB64, payload, TRANSPORT_BLE_CODED, true)
            var allSent = radioFrames.isNotEmpty()
            for (f in radioFrames) {
                if (!writeL2capFrame(targetRoute, MeshFrameCodec.encodePayload(f))) {
                    allSent = false
                    break
                }
            }
            if (allSent) return
        }

        // 3. Fallback to BLE GATT client bound strictly to targetRoute
        connectedClients[targetRoute]?.let { gatt ->
            val radioFrames = core.meshRadioPrepareFrames(peerB64, payload, TRANSPORT_BLE_CODED, true)
            for (f in radioFrames) {
                runCatching { enqueueBleFrame(gatt, MeshFrameCodec.encodePayload(f)) }
            }
            return
        }

        // 4. Fallback to Wi-Fi Direct TCP socket bound strictly to targetRoute
        tcpSocketsByRoute[targetRoute]?.let { socket ->
            val radioFrames = core.meshRadioPrepareFrames(peerB64, payload, TRANSPORT_LAN_MULTICAST, true)
            p2pScope.launch {
                for (f in radioFrames) {
                    runCatching { writeTcpFrame(socket, MeshFrameCodec.encodePayload(f), "Wi-Fi Direct payload") }
                        .onFailure {
                            closeTcpRoute(targetRoute, socket)
                            return@launch
                        }
                }
            }
        }
    }

    // =========================================================================
    // 6. WI-FI DIRECT (DNS-SD `_ada_mesh._tcp` ONLY, BOUND STRICTLY TO P2P INTERFACE)
    // =========================================================================

    @Throws(SecurityException::class)
    private fun startWifiDirect() {
        val manager = wifiP2pManager ?: return
        val ch = try {
            manager.initialize(context, context.mainLooper, null)
        } catch (e: Exception) {
            Log.e(TAG, "Wi-Fi Direct channel init failed (hotspot active?)", e)
            null
        }
        if (ch == null) {
            Log.w(TAG, "Wi-Fi Direct unavailable — skipping P2P init")
            return
        }
        wifiP2pChannel = ch

        // Register ADA DNS-SD service so we ONLY connect to ADA Mesh peers (never random TVs/printers!)
        val svcInfo = WifiP2pDnsSdServiceInfo.newInstance(
            WIFI_DIRECT_SERVICE_INSTANCE,
            WIFI_DIRECT_SERVICE_TYPE,
            mapOf("proto" to "ada_mesh_v2"),
        )
        localP2pServiceInfo = svcInfo
        manager.addLocalService(ch, svcInfo, object : WifiP2pManager.ActionListener {
            override fun onSuccess() { Log.d(TAG, "Wi-Fi Direct DNS-SD service advertised: $WIFI_DIRECT_SERVICE_TYPE") }
            override fun onFailure(reason: Int) { Log.w(TAG, "Wi-Fi Direct addLocalService failed: $reason") }
        })

        manager.setDnsSdResponseListeners(
            ch,
            { instanceName, registrationType, srcDevice ->
                if (instanceName.equals(WIFI_DIRECT_SERVICE_INSTANCE, ignoreCase = true) &&
                    registrationType.startsWith(WIFI_DIRECT_SERVICE_TYPE, ignoreCase = true)
                ) {
                    maybeConnectAdaWifiPeer(srcDevice)
                }
            },
            { _, _, _ -> },
        )

        val svcReq = WifiP2pDnsSdServiceRequest.newInstance(WIFI_DIRECT_SERVICE_TYPE)
        p2pServiceRequest = svcReq
        manager.addServiceRequest(ch, svcReq, object : WifiP2pManager.ActionListener {
            override fun onSuccess() { discoverAdaWifiServices() }
            override fun onFailure(reason: Int) { Log.w(TAG, "Wi-Fi Direct addServiceRequest failed: $reason") }
        })

        p2pReceiver = object : BroadcastReceiver() {
            override fun onReceive(c: Context?, intent: Intent?) {
                when (intent?.action) {
                    WifiP2pManager.WIFI_P2P_STATE_CHANGED_ACTION -> {
                        val state = intent.getIntExtra(WifiP2pManager.EXTRA_WIFI_STATE, -1)
                        if (state == WifiP2pManager.WIFI_P2P_STATE_ENABLED && currentBatteryTier != BatteryTier.CRITICAL) {
                            discoverAdaWifiServices()
                        }
                    }
                    WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION -> {
                        @Suppress("DEPRECATION")
                        val networkInfo: android.net.NetworkInfo? =
                            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                intent.getParcelableExtra(WifiP2pManager.EXTRA_NETWORK_INFO, android.net.NetworkInfo::class.java)
                            } else {
                                @Suppress("DEPRECATION")
                                intent.getParcelableExtra(WifiP2pManager.EXTRA_NETWORK_INFO)
                            }
                        @Suppress("DEPRECATION")
                        if (networkInfo?.isConnected == true) {
                            wifiP2pManager?.requestConnectionInfo(wifiP2pChannel) { info ->
                                val ownerAddr = info.groupOwnerAddress ?: return@requestConnectionInfo
                                if (info.groupFormed && info.isGroupOwner) {
                                    Log.d(TAG, "Wi-Fi Direct Group Owner on ${ownerAddr.hostAddress}. Starting P2P-bound server.")
                                    startWifiDirectServer(ownerAddr)
                                } else if (info.groupFormed) {
                                    Log.d(TAG, "Wi-Fi Direct Peer connected to Group Owner ${ownerAddr.hostAddress}")
                                    connectWifiDirectSocket(ownerAddr)
                                }
                            }
                        }
                    }
                }
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.registerReceiver(p2pReceiver, intentFilter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            context.registerReceiver(p2pReceiver, intentFilter)
        }
    }

    private fun stopWifiDirect() {
        p2pReceiver?.let { runCatching { context.unregisterReceiver(it) } }
        p2pReceiver = null

        runCatching { serverSocket?.close() }
        serverSocket = null

        tcpSocketsByRoute.values.forEach { s ->
            socketWriteLocks.remove(s)
            runCatching { s.close() }
        }
        tcpSocketsByRoute.clear()
        p2pConnectLastAttemptMs.clear()

        val ch = wifiP2pChannel ?: return
        localP2pServiceInfo?.let { runCatching { wifiP2pManager?.removeLocalService(ch, it, null) } }
        p2pServiceRequest?.let { runCatching { wifiP2pManager?.removeServiceRequest(ch, it, null) } }
        localP2pServiceInfo = null
        p2pServiceRequest = null
        runCatching { wifiP2pManager?.cancelConnect(ch, null) }
        runCatching { wifiP2pManager?.removeGroup(ch, null) }
        wifiP2pChannel = null
    }

    @Throws(SecurityException::class)
    private fun discoverAdaWifiServices() {
        wifiP2pManager?.discoverServices(wifiP2pChannel, object : WifiP2pManager.ActionListener {
            override fun onSuccess() { Log.d(TAG, "Wi-Fi Direct DNS-SD service discovery started") }
            override fun onFailure(reasonCode: Int) { Log.d(TAG, "Wi-Fi Direct service discovery failed: $reasonCode") }
        })
    }

    @Throws(SecurityException::class)
    private fun maybeConnectAdaWifiPeer(device: WifiP2pDevice) {
        if (tcpSocketsByRoute.size >= MAX_WIFI_DIRECT_SOCKETS) return
        val addr = device.deviceAddress ?: return
        val now = System.currentTimeMillis()
        val prev = p2pConnectLastAttemptMs[addr] ?: 0L
        if (now - prev < WIFI_DIRECT_CONNECT_COOLDOWN_MS) return
        p2pConnectLastAttemptMs[addr] = now

        val config = WifiP2pConfig().apply { deviceAddress = addr }
        wifiP2pManager?.connect(wifiP2pChannel, config, object : WifiP2pManager.ActionListener {
            override fun onSuccess() { Log.d(TAG, "Connecting to ADA Wi-Fi Direct peer $addr") }
            override fun onFailure(reason: Int) { Log.d(TAG, "Wi-Fi Direct connect failed ($addr): $reason") }
        })
    }

    /**
     * Binds the Wi-Fi Direct TCP ServerSocket EXCLUSIVELY to the P2P group interface address
     * (`groupOwnerAddress`, e.g. 192.168.49.1) — NEVER `0.0.0.0`!
     */
    private fun startWifiDirectServer(groupOwnerAddress: InetAddress) {
        if (groupOwnerAddress.isAnyLocalAddress || groupOwnerAddress.isLoopbackAddress) {
            Log.w(TAG, "Refusing to bind Wi-Fi Direct server on non-P2P address ${groupOwnerAddress.hostAddress}")
            return
        }
        p2pScope.launch {
            try {
                if (serverSocket == null || serverSocket?.isClosed == true) {
                    val ss = ServerSocket().apply {
                        reuseAddress = true
                        bind(InetSocketAddress(groupOwnerAddress, WIFI_DIRECT_PORT), MAX_WIFI_DIRECT_SOCKETS)
                    }
                    serverSocket = ss
                    Log.i(TAG, "Wi-Fi Direct ServerSocket bound strictly to ${groupOwnerAddress.hostAddress}:$WIFI_DIRECT_PORT")
                }
                while (isRunning) {
                    val client = serverSocket?.accept() ?: break
                    if (tcpSocketsByRoute.size >= MAX_WIFI_DIRECT_SOCKETS) {
                        runCatching { client.close() }
                        continue
                    }
                    handleSocketConnection(client)
                }
            } catch (e: Exception) {
                if (isRunning) Log.e(TAG, "Wi-Fi Direct ServerSocket error: ${e.message}")
            }
        }
    }

    private fun connectWifiDirectSocket(ownerAddr: InetAddress) {
        p2pScope.launch {
            try {
                val socket = Socket()
                socket.connect(InetSocketAddress(ownerAddr, WIFI_DIRECT_PORT), 5000)
                handleSocketConnection(socket)
            } catch (e: Exception) {
                Log.d(TAG, "Wi-Fi Direct client connect error: ${e.message}")
            }
        }
    }

    private fun handleSocketConnection(socket: Socket) {
        val routeId = socket.inetAddress?.hostAddress ?: "wifi-direct-peer"
        tcpSocketsByRoute[routeId] = socket
        socketWriteLocks[socket] = Any()
        sendSignedBeaconViaTcp(socket)

        p2pScope.launch {
            val input: InputStream = socket.getInputStream()
            val buffer = ByteArray(8192)
            try {
                while (isRunning && !socket.isClosed) {
                    val len = input.read(buffer)
                    if (len == -1) break
                    val chunk = buffer.copyOfRange(0, len)
                    onReceivedStreamBytes(TRANSPORT_LAN_MULTICAST, routeId, -55, chunk)
                }
            } catch (e: Exception) {
                Log.d(TAG, "Wi-Fi Direct socket read ended ($routeId): ${e.message}")
            } finally {
                closeTcpRoute(routeId, socket)
            }
        }
    }
}
