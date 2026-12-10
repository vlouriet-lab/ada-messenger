package com.ada.messenger.desktop.core

import kotlinx.coroutines.*
import org.json.JSONArray
import java.net.DatagramPacket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.MulticastSocket
import java.net.NetworkInterface
import java.util.concurrent.ConcurrentHashMap

/**
 * Hardened Off-Grid P2P Radio / LAN Multicast Engine for Windows Desktop (Stage 4).
 *
 * Security invariants:
 *  1. Strictly opt-in (disabled by default; forcibly stopped whenever `relayOnly == true`).
 *  2. Zero UDP ACK reflection: never replies to arbitrary `packet.port` or unknown sources.
 *     ACKs (strictly 14-byte `FrameType::Ack`) are sent ONLY to `MULTICAST_PORT` for peers
 *     already authenticated via an Ed25519-signed rotating `BeaconV2` in `directPeerRoutes`.
 *  3. `directPeerRoutes` is synchronized strictly from Rust's authenticated route table
 *     (`core.meshRadioListRoutesJson()`) and ignores loopback/self/non-private addresses.
 *  4. `sendBytes` transmits ONLY to an authenticated peer in `directPeerRoutes` (no blind
 *     unauthenticated LAN broadcast fanout).
 */
class DesktopP2pRadioEngine(
    private val core: DesktopAdaCore,
    private val scope: CoroutineScope = CoroutineScope(Dispatchers.IO + SupervisorJob()),
) {
    companion object {
        const val TRANSPORT_LAN_MULTICAST = 4
        private const val MULTICAST_GROUP = "239.255.42.99"
        private const val MULTICAST_PORT = 45824
        private const val BEACON_INTERVAL_MS = 10_000L
        private const val FRAME_TYPE_ACK = 0x05
        private const val COMPACT_ACK_SIZE = 14
    }

    private var socket: MulticastSocket? = null
    private var groupAddress: InetAddress? = null
    private var multicastIf: NetworkInterface? = null
    @Volatile
    private var isRunning = false
    private var beaconJob: Job? = null
    private var listenJob: Job? = null

    // Authenticated peers in direct LAN multicast reach: Base64 PeerId -> verified private IP
    internal val directPeerRoutes = ConcurrentHashMap<String, InetAddress>()
    private var localAddresses: Set<String> = emptySet()

    val peerCount: Int get() = directPeerRoutes.size
    val isEngineRunning: Boolean get() = isRunning

    @Synchronized
    fun start() {
        if (isRunning) return
        isRunning = true
        localAddresses = collectLocalAddresses()

        try {
            val group = InetAddress.getByName(MULTICAST_GROUP)
            groupAddress = group
            val netIf = findMulticastInterface()
            multicastIf = netIf
            val s = MulticastSocket(MULTICAST_PORT).apply {
                timeToLive = 1 // Keep strictly link-local (never cross routers)
                if (netIf != null) {
                    joinGroup(InetSocketAddress(group, MULTICAST_PORT), netIf)
                } else {
                    @Suppress("DEPRECATION")
                    joinGroup(group)
                }
            }
            socket = s

            startListener(s)
            startBeaconBroadcast()
        } catch (e: Exception) {
            isRunning = false
            DesktopCallLog.warn("DesktopP2pRadioEngine failed to start multicast socket: ${e.message}")
        }
    }

    @Synchronized
    fun stop() {
        isRunning = false
        beaconJob?.cancel()
        beaconJob = null
        listenJob?.cancel()
        listenJob = null

        try {
            val g = groupAddress
            val nif = multicastIf
            if (g != null && nif != null) {
                socket?.leaveGroup(InetSocketAddress(g, MULTICAST_PORT), nif)
            } else if (g != null) {
                @Suppress("DEPRECATION")
                socket?.leaveGroup(g)
            }
            socket?.close()
        } catch (_: Exception) {
        }
        socket = null
        groupAddress = null
        multicastIf = null
        directPeerRoutes.clear()
    }

    private fun startBeaconBroadcast() {
        beaconJob = scope.launch {
            while (isActive && isRunning) {
                try {
                    val beacon = core.meshRadioGenerateBeacon()
                    if (beacon != null && beacon.isNotEmpty()) {
                        broadcastFrame(beacon)
                    }
                    syncAuthenticatedRoutes()
                } catch (e: Exception) {
                    DesktopCallLog.warn("DesktopP2pRadioEngine beacon error: ${e.message}")
                }
                delay(BEACON_INTERVAL_MS)
            }
        }
    }

    private fun startListener(socket: MulticastSocket) {
        listenJob = scope.launch {
            val buffer = ByteArray(2048)
            while (isActive && isRunning) {
                try {
                    val packet = DatagramPacket(buffer, buffer.size)
                    socket.receive(packet)

                    val senderAddr = packet.address ?: continue
                    val senderIp = senderAddr.hostAddress ?: continue
                    // Drop our own multicast echoes and any non-LAN/public source addresses
                    if (senderIp in localAddresses || !isPrivateOrLinkLocal(senderAddr)) {
                        continue
                    }

                    val receivedBytes = packet.data.copyOfRange(packet.offset, packet.offset + packet.length)
                    if (receivedBytes.size < COMPACT_ACK_SIZE) continue

                    val response = core.meshRadioProcessFrame(
                        receivedBytes,
                        TRANSPORT_LAN_MULTICAST,
                        senderIp,
                        -50,
                    )

                    syncAuthenticatedRoutes()

                    // Anti-reflection rule: NEVER send UDP replies to arbitrary `packet.port` or
                    // unauthenticated senders. Only transmit a 14-byte ACK to fixed MULTICAST_PORT
                    // for a peer whose route is cryptographically verified in `directPeerRoutes`.
                    if (response != null &&
                        response.size == COMPACT_ACK_SIZE &&
                        (response[0].toInt() and 0x0F) == FRAME_TYPE_ACK &&
                        directPeerRoutes.values.any { it.hostAddress == senderIp }
                    ) {
                        sendDirect(senderAddr, MULTICAST_PORT, response)
                    }
                } catch (e: Exception) {
                    if (isRunning) {
                        DesktopCallLog.warn("DesktopP2pRadioEngine receive error: ${e.message}")
                    }
                }
            }
        }
    }

    internal fun syncAuthenticatedRoutes() {
        val json = runCatching { core.meshRadioListRoutesJson() }.getOrNull() ?: return
        runCatching {
            val arr = JSONArray(json)
            val fresh = HashMap<String, InetAddress>()
            for (i in 0 until arr.length()) {
                val obj = arr.optJSONObject(i) ?: continue
                if (obj.optInt("transport", -1) != TRANSPORT_LAN_MULTICAST) continue
                val peerId = obj.optString("peer_id", "")
                val hwAddr = obj.optString("hw_addr", "")
                if (peerId.isBlank() || hwAddr.isBlank() || hwAddr in localAddresses) continue
                val addr = runCatching { InetAddress.getByName(hwAddr) }.getOrNull() ?: continue
                if (isPrivateOrLinkLocal(addr)) {
                    fresh[peerId] = addr
                }
            }
            directPeerRoutes.keys.retainAll(fresh.keys)
            directPeerRoutes.putAll(fresh)
        }
    }

    fun sendBytes(peerB64: String, wireBytes: ByteArray): Boolean {
        if (!isRunning) return false
        syncAuthenticatedRoutes()

        val targetAddr = directPeerRoutes[peerB64] ?: return false
        val frames = core.meshRadioPrepareFrames(
            peerB64,
            wireBytes,
            transportKind = TRANSPORT_LAN_MULTICAST,
            requiresAck = true,
        )
        if (frames.isEmpty()) return false

        for (f in frames) {
            sendDirect(targetAddr, MULTICAST_PORT, f)
        }
        return true
    }

    private fun broadcastFrame(frame: ByteArray) {
        val s = socket ?: return
        val group = groupAddress ?: return
        try {
            val packet = DatagramPacket(frame, frame.size, group, MULTICAST_PORT)
            s.send(packet)
        } catch (e: Exception) {
            DesktopCallLog.warn("DesktopP2pRadioEngine broadcast error: ${e.message}")
        }
    }

    private fun sendDirect(dest: InetAddress, port: Int, frame: ByteArray) {
        val s = socket ?: return
        try {
            val packet = DatagramPacket(frame, frame.size, dest, port)
            s.send(packet)
        } catch (e: Exception) {
            DesktopCallLog.warn("DesktopP2pRadioEngine direct send error: ${e.message}")
        }
    }

    private fun collectLocalAddresses(): Set<String> = runCatching {
        buildSet {
            val interfaces = NetworkInterface.getNetworkInterfaces() ?: return@buildSet
            while (interfaces.hasMoreElements()) {
                val nif = interfaces.nextElement()
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    addrs.nextElement().hostAddress?.let(::add)
                }
            }
        }
    }.getOrDefault(emptySet())

    private fun findMulticastInterface(): NetworkInterface? = runCatching {
        NetworkInterface.getNetworkInterfaces()?.toList()?.firstOrNull { nif ->
            nif.isUp && !nif.isLoopback && nif.supportsMulticast() &&
                nif.inetAddresses.toList().any { it is Inet4Address && !it.isLoopbackAddress }
        }
    }.getOrNull()

    private fun isPrivateOrLinkLocal(addr: InetAddress): Boolean =
        !addr.isLoopbackAddress && (addr.isSiteLocalAddress || addr.isLinkLocalAddress)
}
