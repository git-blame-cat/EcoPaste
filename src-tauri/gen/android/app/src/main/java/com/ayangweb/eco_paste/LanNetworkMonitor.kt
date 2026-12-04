package com.ayangweb.eco_paste

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.core.content.ContextCompat
import java.net.Inet4Address
import java.net.NetworkInterface

/** Tracks default cloud routes, Wi-Fi/hotspot LAN interfaces, and multicast discovery leases. */
internal object LanNetworkMonitor {
    private const val TAG = "EcoPasteBridge"
    private const val ACTION_TETHER_STATE_CHANGED = "android.net.conn.TETHER_STATE_CHANGED"
    private const val ACTION_WIFI_AP_STATE_CHANGED = "android.net.wifi.WIFI_AP_STATE_CHANGED"
    private val HOTSPOT_RECHECK_CHECKPOINTS_MS = longArrayOf(400L, 1200L)

    private enum class NetworkNotificationKind {
        CHANGED,
        LOST,
    }

    private data class PendingNetworkNotification(
        val kind: NetworkNotificationKind,
        val fingerprint: String? = null,
        val interfaceAddresses: String = "",
    )

    private var applicationContext: Context? = null
    private var lanDiscoveryLock: WifiManager.MulticastLock? = null
    private var lanDiscoveryLeaseCount = 0
    private var defaultNetworkCallback: ConnectivityManager.NetworkCallback? = null
    private var defaultNetwork: Network? = null
    private var defaultNetworkFingerprint: String? = null
    private var pendingDefaultNetworkNotification: PendingNetworkNotification? = null
    private var lanNetworkCallback: ConnectivityManager.NetworkCallback? = null
    private var lanNetwork: Network? = null
    private var wifiLanFingerprint: String? = null
    private var wifiLanAddresses = emptySet<String>()
    private var tetheredInterfaceNames: Set<String>? = null
    private var tetheringEventCallback: Any? = null
    private var legacyTetheringReceiver: BroadcastReceiver? = null
    private val lanRefreshHandler = Handler(Looper.getMainLooper())
    private var pendingHotspotRefresh: Runnable? = null
    private var publishedLanFingerprint: String? = null
    private var pendingLanNetworkNotification: PendingNetworkNotification? = null

    fun initialize(context: Context) {
        val appContext = context.applicationContext
        applicationContext = appContext
        registerSyncNetworkCallbacks(appContext)
        refreshLanInterfaceNotification("initialize")
        replayPendingSyncNetworkNotifications()
    }

    /** Replays callbacks that raced with creation of the native synchronization manager. */
    fun onSyncRuntimeReady() {
        refreshLanInterfaceNotification("runtime-ready")
        replayPendingSyncNetworkNotifications()
    }

    /** Android 默认过滤组播；仅在同步端点运行期间允许接收局域网发现报文。 */
    @Synchronized
    fun setLanDiscoveryEnabled(context: Context, enabled: Boolean) {
        if (!enabled) {
            lanDiscoveryLeaseCount = (lanDiscoveryLeaseCount - 1).coerceAtLeast(0)
            if (lanDiscoveryLeaseCount > 0) return
            lanDiscoveryLock?.takeIf { it.isHeld }?.release()
            lanDiscoveryLock = null
            return
        }
        refreshLanInterfaceNotification("discovery-enabled")
        lanDiscoveryLeaseCount += 1
        if (lanDiscoveryLock?.isHeld == true) return

        val wifiManager = context.applicationContext
            .getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
        lanDiscoveryLock = wifiManager.createMulticastLock("EcoPasteLanDiscovery").apply {
            setReferenceCounted(false)
            acquire()
        }
    }

    /** Separates the app's cloud default route from Wi-Fi-only LAN discovery lifecycle. */
    @Synchronized
    private fun registerSyncNetworkCallbacks(context: Context) {
        val connectivityManager = context.getSystemService(Context.CONNECTIVITY_SERVICE)
            as? ConnectivityManager ?: return

        if (defaultNetworkCallback == null) {
            registerDefaultNetworkCallback(connectivityManager)
        }
        if (lanNetworkCallback == null) {
            registerLanNetworkCallback(connectivityManager)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.BAKLAVA) {
            if (tetheringEventCallback == null) {
                registerTetheringEventCallback(context)
            }
        } else if (legacyTetheringReceiver == null) {
            registerLegacyTetheringReceiver(context)
        }
    }

    /** Tracks the network Android selected for this app's cloud traffic. */
    private fun registerDefaultNetworkCallback(connectivityManager: ConnectivityManager) {
        connectivityManager.activeNetwork?.let { network ->
            val properties = connectivityManager.getLinkProperties(network)
            val capabilities = connectivityManager.getNetworkCapabilities(network)
            synchronized(this) {
                defaultNetwork = network
                if (properties != null && capabilities != null) {
                    defaultNetworkFingerprint = networkFingerprint(
                        network,
                        properties,
                        capabilities,
                    )
                }
            }
        }
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                synchronized(this@LanNetworkMonitor) {
                    defaultNetwork = network
                }
                notifyDefaultNetworkChanged(connectivityManager, network, "available")
            }

            override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
                if (!isCurrentDefaultNetwork(network)) return
                notifyDefaultNetworkChanged(
                    connectivityManager,
                    network,
                    "link-properties",
                    properties,
                )
            }

            override fun onCapabilitiesChanged(
                network: Network,
                capabilities: NetworkCapabilities,
            ) {
                if (!isCurrentDefaultNetwork(network)) return
                notifyDefaultNetworkChanged(
                    connectivityManager,
                    network,
                    "capabilities",
                    capabilities = capabilities,
                )
            }

            override fun onLost(network: Network) {
                synchronized(this@LanNetworkMonitor) {
                    if (defaultNetwork != network) return
                    defaultNetwork = null
                    defaultNetworkFingerprint = null
                    queueDefaultNetworkNotification(
                        PendingNetworkNotification(NetworkNotificationKind.LOST),
                        "lost:$network",
                    )
                }
            }
        }
        try {
            connectivityManager.registerDefaultNetworkCallback(callback)
            defaultNetworkCallback = callback
        } catch (error: RuntimeException) {
            Log.w(TAG, "register default sync network callback failed: ${error.message}")
        }
    }

    /** Tracks Wi-Fi independently because only Wi-Fi interfaces may carry LAN discovery. */
    private fun registerLanNetworkCallback(connectivityManager: ConnectivityManager) {
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                synchronized(this@LanNetworkMonitor) {
                    lanNetwork = network
                }
                notifyLanNetworkChanged(connectivityManager, network, "available")
            }

            override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) {
                if (!isCurrentLanNetwork(network)) return
                notifyLanNetworkChanged(connectivityManager, network, "link-properties", properties)
            }

            override fun onLost(network: Network) {
                synchronized(this@LanNetworkMonitor) {
                    if (lanNetwork != network) return
                    lanNetwork = null
                    wifiLanFingerprint = null
                    wifiLanAddresses = emptySet()
                    publishLanInterfaceNotification("wifi-lost:$network")
                }
            }
        }
        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .build()
        try {
            connectivityManager.registerNetworkCallback(request, callback)
            lanNetworkCallback = callback
        } catch (error: RuntimeException) {
            Log.w(TAG, "register LAN sync network callback failed: ${error.message}")
        }
    }

    /** Tracks hotspot interfaces that Android does not expose as Wi-Fi Network objects. */
    private fun registerTetheringEventCallback(context: Context) {
        try {
            tetheringEventCallback = TetheringMonitorApi36.register(context) { interfaceNames ->
                synchronized(this@LanNetworkMonitor) {
                    tetheredInterfaceNames = interfaceNames
                    scheduleHotspotLanRefresh("tethering-changed")
                }
            }
        } catch (error: RuntimeException) {
            Log.w(TAG, "register tethering callback failed: ${error.message}")
        }
    }

    /** Tracks hotspot toggles on Android 15 and older where TetheringManager callbacks are unavailable. */
    private fun registerLegacyTetheringReceiver(context: Context) {
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                val action = intent?.action ?: return
                if (action != ACTION_TETHER_STATE_CHANGED && action != ACTION_WIFI_AP_STATE_CHANGED) {
                    return
                }
                scheduleHotspotLanRefresh("legacy-tethering:$action")
            }
        }
        val filter = IntentFilter().apply {
            addAction(ACTION_TETHER_STATE_CHANGED)
            addAction(ACTION_WIFI_AP_STATE_CHANGED)
        }
        try {
            ContextCompat.registerReceiver(
                context,
                receiver,
                filter,
                ContextCompat.RECEIVER_EXPORTED,
            )
            legacyTetheringReceiver = receiver
        } catch (error: RuntimeException) {
            Log.w(TAG, "register legacy tethering receiver failed: ${error.message}")
        }
    }

    /** Coalesces duplicate default-network callbacks without hiding effective path changes. */
    @Synchronized
    private fun notifyDefaultNetworkChanged(
        connectivityManager: ConnectivityManager,
        network: Network,
        reason: String,
        properties: LinkProperties? = null,
        capabilities: NetworkCapabilities? = null,
    ) {
        val currentProperties = properties ?: connectivityManager.getLinkProperties(network)
            ?: return
        val currentCapabilities = capabilities
            ?: connectivityManager.getNetworkCapabilities(network)
            ?: return
        val fingerprint = networkFingerprint(network, currentProperties, currentCapabilities)
        if (defaultNetwork != network || defaultNetworkFingerprint == fingerprint) return
        defaultNetworkFingerprint = fingerprint
        Log.i(TAG, "default sync network changed ($reason): $fingerprint")
        queueDefaultNetworkNotification(
            PendingNetworkNotification(
                kind = NetworkNotificationKind.CHANGED,
                fingerprint = fingerprint,
            ),
            "$reason:$fingerprint",
        )
    }

    /** Coalesces duplicate Wi-Fi callbacks and requires at least one usable interface address. */
    @Synchronized
    private fun notifyLanNetworkChanged(
        connectivityManager: ConnectivityManager,
        network: Network,
        reason: String,
        properties: LinkProperties? = null,
    ) {
        val currentProperties = properties ?: connectivityManager.getLinkProperties(network)
            ?: return
        val multicastInterfaces = currentProperties.linkAddresses
            .map { it.address }
            .filterIsInstance<Inet4Address>()
            .map { it.hostAddress.orEmpty() }
            .filter { it.isNotEmpty() }
            .sorted()
        if (multicastInterfaces.isEmpty()) return

        val fingerprint = listOf(
            network.toString(),
            currentProperties.interfaceName.orEmpty(),
            multicastInterfaces.joinToString(","),
        ).joinToString(":")
        if (lanNetwork != network) return
        if (wifiLanFingerprint != fingerprint) {
            wifiLanFingerprint = fingerprint
            wifiLanAddresses = multicastInterfaces.toSet()
        }
        publishLanInterfaceNotification("wifi-$reason")
    }

    /** Debounces hotspot state bursts and runs bounded rechecks for late IPv4 assignment/teardown. */
    @Synchronized
    private fun scheduleHotspotLanRefresh(reason: String) {
        pendingHotspotRefresh?.let { lanRefreshHandler.removeCallbacks(it) }
        pendingHotspotRefresh = null
        refreshLanInterfaceNotification(reason)
        scheduleHotspotRecheckStep(reason, 0)
    }

    @Synchronized
    private fun scheduleHotspotRecheckStep(reason: String, stepIndex: Int) {
        if (stepIndex >= HOTSPOT_RECHECK_CHECKPOINTS_MS.size) return
        val checkpointMs = HOTSPOT_RECHECK_CHECKPOINTS_MS[stepIndex]
        val waitMs = if (stepIndex == 0) {
            checkpointMs
        } else {
            checkpointMs - HOTSPOT_RECHECK_CHECKPOINTS_MS[stepIndex - 1]
        }
        lateinit var task: Runnable
        task = Runnable {
            synchronized(this@LanNetworkMonitor) {
                if (pendingHotspotRefresh !== task) return@Runnable
                pendingHotspotRefresh = null
                refreshLanInterfaceNotification("$reason-recheck-${checkpointMs}ms")
                scheduleHotspotRecheckStep(reason, stepIndex + 1)
            }
        }
        pendingHotspotRefresh = task
        lanRefreshHandler.postDelayed(task, waitMs)
    }

    /** Publishes the union of client Wi-Fi and hotspot interfaces without background polling. */
    @Synchronized
    private fun refreshLanInterfaceNotification(reason: String) {
        val connectivityManager = applicationContext
            ?.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        val network = lanNetwork
        if (connectivityManager != null && network != null) {
            val properties = connectivityManager.getLinkProperties(network)
            if (properties != null) {
                notifyLanNetworkChanged(connectivityManager, network, reason, properties)
                return
            }
        }
        publishLanInterfaceNotification(reason)
    }

    /** Sends only meaningful interface-set changes to the Rust synchronization runtime. */
    @Synchronized
    private fun publishLanInterfaceNotification(reason: String) {
        val hotspotAddresses = collectHotspotInterfaceAddresses(tetheredInterfaceNames)
        val multicastInterfaces = (wifiLanAddresses + hotspotAddresses).sorted()
        if (multicastInterfaces.isEmpty()) {
            if (publishedLanFingerprint == null) return
            publishedLanFingerprint = null
            Log.i(TAG, "LAN sync network lost ($reason)")
            queueLanNetworkNotification(
                PendingNetworkNotification(NetworkNotificationKind.LOST),
                reason,
            )
            return
        }

        val fingerprint = listOf(
            wifiLanFingerprint.orEmpty(),
            tetheredInterfaceNames.orEmpty().sorted().joinToString(","),
            multicastInterfaces.joinToString(","),
        ).joinToString(":")
        if (publishedLanFingerprint == fingerprint) return
        publishedLanFingerprint = fingerprint
        Log.i(TAG, "LAN sync interfaces changed ($reason): $fingerprint")
        queueLanNetworkNotification(
            PendingNetworkNotification(
                kind = NetworkNotificationKind.CHANGED,
                fingerprint = fingerprint,
                interfaceAddresses = multicastInterfaces.joinToString(","),
            ),
            "$reason:$fingerprint",
        )
    }

    /** Resolves private IPv4 addresses from exact tethering names or conservative legacy names. */
    private fun collectHotspotInterfaceAddresses(
        exactInterfaceNames: Set<String>?,
    ): Set<String> {
        return try {
            val interfaces = NetworkInterface.getNetworkInterfaces()?.toList().orEmpty()
            interfaces
                .filter { networkInterface ->
                    val selected = exactInterfaceNames?.contains(networkInterface.name)
                        ?: isLikelyHotspotInterfaceName(networkInterface.name)
                    selected && networkInterface.isUp && !networkInterface.isLoopback &&
                        !networkInterface.isVirtual && networkInterface.supportsMulticast()
                }
                .flatMap { it.inetAddresses.toList() }
                .filterIsInstance<Inet4Address>()
                .filter { !it.isLoopbackAddress && (it.isSiteLocalAddress || it.isLinkLocalAddress) }
                .mapNotNull { it.hostAddress }
                .toSet()
        } catch (error: Exception) {
            Log.d(TAG, "read hotspot interfaces failed: ${error.message}")
            emptySet()
        }
    }

    /** Includes only properties that change the effective outbound QUIC path. */
    private fun networkFingerprint(
        network: Network,
        properties: LinkProperties,
        capabilities: NetworkCapabilities,
    ): String {
        val addresses = properties.linkAddresses
            .map { it.address }
            .filterIsInstance<Inet4Address>()
            .map { it.hostAddress.orEmpty() }
            .filter { it.isNotEmpty() }
            .sorted()
        val routes = properties.routes
            .filter { it.destination.address is Inet4Address }
            .map { route ->
                "${route.destination}:${route.gateway?.hostAddress.orEmpty()}"
            }
            .sorted()
        val transports = listOf(
            NetworkCapabilities.TRANSPORT_CELLULAR to "cellular",
            NetworkCapabilities.TRANSPORT_WIFI to "wifi",
            NetworkCapabilities.TRANSPORT_BLUETOOTH to "bluetooth",
            NetworkCapabilities.TRANSPORT_ETHERNET to "ethernet",
            NetworkCapabilities.TRANSPORT_VPN to "vpn",
        ).filter { (transport, _) -> capabilities.hasTransport(transport) }
            .joinToString(",") { (_, label) -> label }

        return listOf(
            network.toString(),
            properties.interfaceName.orEmpty(),
            transports,
            addresses.joinToString(","),
            routes.joinToString(","),
        ).joinToString(":")
    }

    @Synchronized
    private fun isCurrentDefaultNetwork(network: Network): Boolean {
        return defaultNetwork == network
    }

    @Synchronized
    private fun isCurrentLanNetwork(network: Network): Boolean {
        return lanNetwork == network
    }

    /** Retains the latest callback until the native synchronization manager confirms receipt. */
    @Synchronized
    private fun queueDefaultNetworkNotification(
        notification: PendingNetworkNotification,
        reason: String,
    ) {
        pendingDefaultNetworkNotification = notification
        deliverDefaultNetworkNotification(notification, reason)
    }

    @Synchronized
    private fun queueLanNetworkNotification(
        notification: PendingNetworkNotification,
        reason: String,
    ) {
        pendingLanNetworkNotification = notification
        deliverLanNetworkNotification(notification, reason)
    }

    /** Replays only callbacks that arrived before the Tauri synchronization runtime was ready. */
    @Synchronized
    private fun replayPendingSyncNetworkNotifications() {
        pendingDefaultNetworkNotification?.let { notification ->
            deliverDefaultNetworkNotification(notification, "runtime-ready-replay")
        }
        pendingLanNetworkNotification?.let { notification ->
            deliverLanNetworkNotification(notification, "runtime-ready-replay")
        }
    }

    @Synchronized
    private fun deliverDefaultNetworkNotification(
        notification: PendingNetworkNotification,
        reason: String,
    ) {
        val delivered = try {
            when (notification.kind) {
                NetworkNotificationKind.CHANGED -> EcoPasteBridge.notifySyncDefaultNetworkChanged()
                NetworkNotificationKind.LOST -> EcoPasteBridge.notifySyncDefaultNetworkLost()
            }
        } catch (error: Throwable) {
            Log.w(TAG, "notify default sync network failed ($reason): ${error.message}")
            false
        }
        if (!delivered) {
            Log.d(TAG, "default sync network notification pending ($reason)")
            return
        }
        if (pendingDefaultNetworkNotification == notification) {
            pendingDefaultNetworkNotification = null
        }
    }

    @Synchronized
    private fun deliverLanNetworkNotification(
        notification: PendingNetworkNotification,
        reason: String,
    ) {
        val delivered = try {
            when (notification.kind) {
                NetworkNotificationKind.CHANGED ->
                    EcoPasteBridge.notifySyncLanNetworkChanged(notification.interfaceAddresses)
                NetworkNotificationKind.LOST -> EcoPasteBridge.notifySyncLanNetworkLost()
            }
        } catch (error: Throwable) {
            Log.w(TAG, "notify LAN sync network failed ($reason): ${error.message}")
            false
        }
        if (!delivered) {
            Log.d(TAG, "LAN sync network notification pending ($reason)")
            return
        }
        if (pendingLanNetworkNotification == notification) {
            pendingLanNetworkNotification = null
        }
    }
}
