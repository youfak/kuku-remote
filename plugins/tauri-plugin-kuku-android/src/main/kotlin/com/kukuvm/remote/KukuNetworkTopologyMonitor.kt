package com.kukuvm.remote

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Shared zero-sensitive-permission Android network topology watcher (`ACCESS_NETWORK_STATE` only,
 * compliant across `controller`, `agent`, and `full` flavors).
 *
 * Collects live `Network.getNetworkHandle()`, `NET_CAPABILITY_NOT_VPN`, transport medium
 * (`wifi` / `ethernet` / `cellular` / `vpn`), `LinkProperties` addresses, and VPN subnet routes,
 * syncing them to Rust `p2p::android_net` so LAN/STUN/P2P sockets bind directly via NDK
 * `android_setsocknetwork` without traversing userspace `tun0` queues.
 */
object KukuNetworkTopologyMonitor {
    private val attached = AtomicBoolean(false)
    @Volatile
    private var nativeLibReady = false

    @JvmStatic
    fun attach(context: Context) {
        val appCtx = context.applicationContext ?: context
        ensureNativeLoaded()
        if (!attached.compareAndSet(false, true)) {
            syncSnapshot(appCtx)
            return
        }
        syncSnapshot(appCtx)
        runCatching {
            val cm = appCtx.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                ?: return
            val req = NetworkRequest.Builder()
                .removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                .build()
            cm.registerNetworkCallback(
                req,
                object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) = syncSnapshot(appCtx)
                    override fun onLost(network: Network) = syncSnapshot(appCtx)
                    override fun onCapabilitiesChanged(
                        network: Network,
                        networkCapabilities: NetworkCapabilities,
                    ) = syncSnapshot(appCtx)

                    override fun onLinkPropertiesChanged(
                        network: Network,
                        linkProperties: android.net.LinkProperties,
                    ) = syncSnapshot(appCtx)
                },
            )
        }
    }

    private fun ensureNativeLoaded(): Boolean {
        if (nativeLibReady) return true
        return synchronized(this) {
            if (nativeLibReady) return true
            runCatching {
                System.loadLibrary("kuku_remote_app_lib")
                nativeLibReady = true
                true
            }.getOrDefault(false)
        }
    }

    @JvmStatic
    fun syncSnapshot(context: Context) {
        if (!ensureNativeLoaded()) return
        runCatching {
            val cm = context.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                ?: return
            @Suppress("DEPRECATION")
            val networks = cm.allNetworks ?: emptyArray()
            val arr = JSONArray()
            for (net in networks) {
                val caps = cm.getNetworkCapabilities(net) ?: continue
                val lp = cm.getLinkProperties(net)
                val obj = JSONObject()
                obj.put("net_handle", net.networkHandle)
                obj.put(
                    "is_not_vpn",
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN),
                )
                obj.put(
                    "has_internet",
                    caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET),
                )
                val transport = when {
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN) -> "vpn"
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
                    caps.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
                    else -> "other"
                }
                obj.put("transport", transport)
                obj.put("if_name", lp?.interfaceName ?: "")
                if (lp != null && lp.mtu > 0) {
                    obj.put("mtu", lp.mtu)
                }

                val addrsJson = JSONArray()
                if (lp != null) {
                    for (la in lp.linkAddresses) {
                        val hostAddr = la.address?.hostAddress?.substringBefore('%') ?: continue
                        val aObj = JSONObject()
                        aObj.put("ip", hostAddr)
                        aObj.put("prefix_len", la.prefixLength)
                        addrsJson.put(aObj)
                    }
                }
                obj.put("addrs", addrsJson)

                val routesJson = JSONArray()
                var defaultGw: String? = null
                if (lp != null) {
                    for (ri in lp.routes) {
                        val dest = ri.destination
                        val destIp = dest.address?.hostAddress?.substringBefore('%') ?: continue
                        val rObj = JSONObject()
                        rObj.put("ip", destIp)
                        rObj.put("prefix_len", dest.prefixLength)
                        routesJson.put(rObj)
                        if (defaultGw == null && dest.prefixLength == 0) {
                            val gwHost = ri.gateway?.hostAddress?.substringBefore('%')
                            if (!gwHost.isNullOrEmpty() && gwHost != "0.0.0.0" && gwHost != "::") {
                                defaultGw = gwHost
                            }
                        }
                    }
                }
                obj.put("routes", routesJson)
                if (defaultGw != null) {
                    obj.put("gateway", defaultGw)
                }
                arr.put(obj)
            }
            nativeOnAndroidNetworksChanged(arr.toString())
        }
    }

    @JvmStatic
    private external fun nativeOnAndroidNetworksChanged(snapshotJson: String)
}
