package com.kukuvm.remote.controller

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ShortcutManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.provider.Settings
import android.util.Base64
import android.webkit.WebView
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import app.tauri.PermissionState
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.kukuvm.remote.KukuBiometricBridge
import com.kukuvm.remote.KukuClipboardBridge
import com.kukuvm.remote.KukuKeyAttestationBridge
import com.kukuvm.remote.KukuNetworkTopologyMonitor
import com.kukuvm.remote.KukuPipBridge
import com.kukuvm.remote.KukuWindowInsetsBridge
import com.kukuvm.remote.LanMulticastLockManager
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress

@InvokeArg
class ControllerPipArgs {
    var eligible: Boolean = false
    var width: Int = 16
    var height: Int = 9
}

@InvokeArg
class SystemBarThemeArgs {
    var light: Boolean = false
}

@InvokeArg
class ControllerScreenOrientationArgs {
    var orientation: String = "auto"
}

@InvokeArg
class ControllerImmersiveBarsArgs {
    var immersive: Boolean = false
}

@InvokeArg
class ControllerExternalUrlArgs {
    var url: String = ""
}

@InvokeArg
class ControllerBiometricArgs {
    var title: String = ""
    var subtitle: String = ""
    var cancelText: String = ""
}

@InvokeArg
class ControllerClipboardArgs {
    var text: String = ""
}

@InvokeArg
class PinShortcutArgs {
    var shortcutId: String = ""
    lateinit var shortLabel: String
    lateinit var launchSchemeUrl: String
    var iconBase64: String? = null
}

@InvokeArg
class SendWolMagicPacketArgs {
    var macs: List<String>? = null
    var broadcastAddrs: List<String>? = null
}

/**
 * Tauri 2 Controller Plugin (`com.kukuvm.remote` & `.full`, `docs/08` §6.2 & §7.2).
 */
@TauriPlugin(
    permissions = [
        Permission(strings = [Manifest.permission.CAMERA], alias = "camera"),
    ],
)
class KukuControllerPlugin(private val activity: Activity) : Plugin(activity) {

    override fun load(webView: WebView) {
        super.load(webView)
        runCatching { activity.getExternalFilesDir("diagnostics")?.mkdirs() }
        KukuWindowInsetsBridge.attach(activity, webView)
        KukuClipboardBridge.attach(activity)
        LanMulticastLockManager.registerActivity(activity)
        KukuNetworkTopologyMonitor.attach(activity)
        KukuKeyAttestationBridge.attach(activity)
    }

    @Command
    fun setSystemBarTheme(invoke: Invoke) {
        val args = invoke.parseArgs(SystemBarThemeArgs::class.java)
        KukuWindowInsetsBridge.setSystemBarTheme(activity, args.light)
        invoke.resolve()
    }

    @Command
    fun setScreenOrientation(invoke: Invoke) {
        val args = invoke.parseArgs(ControllerScreenOrientationArgs::class.java)
        val applied = KukuWindowInsetsBridge.setScreenOrientation(activity, args.orientation)
        val ret = JSObject()
        ret.put("supported", true)
        ret.put("orientation", applied)
        invoke.resolve(ret)
    }

    @Command
    fun setImmersiveSystemBars(invoke: Invoke) {
        val args = invoke.parseArgs(ControllerImmersiveBarsArgs::class.java)
        KukuWindowInsetsBridge.setImmersiveSystemBars(activity, args.immersive)
        val ret = JSObject()
        ret.put("supported", true)
        ret.put("immersive", args.immersive)
        invoke.resolve(ret)
    }

    @Command
    fun openExternalUrl(invoke: Invoke) {
        val clean = invoke.parseArgs(ControllerExternalUrlArgs::class.java).url.trim()
        if (!clean.startsWith("https://") && !clean.startsWith("http://")) {
            invoke.reject("Only http/https URLs are supported")
            return
        }
        activity.runOnUiThread {
            runCatching {
                val intent = Intent(Intent.ACTION_VIEW, Uri.parse(clean)).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                activity.startActivity(intent)
                val ret = JSObject()
                ret.put("opened", true)
                invoke.resolve(ret)
            }.onFailure { err ->
                invoke.reject(err.message ?: "Failed to open external browser")
            }
        }
    }

    @Command
    fun checkBiometric(invoke: Invoke) {
        val ret = JSObject()
        ret.put("available", KukuBiometricBridge.isAvailable(activity))
        invoke.resolve(ret)
    }

    @Command
    fun authenticateBiometric(invoke: Invoke) {
        val args = invoke.parseArgs(ControllerBiometricArgs::class.java)
        KukuBiometricBridge.authenticate(
            activity = activity,
            title = args.title,
            subtitle = args.subtitle,
            cancelText = args.cancelText,
        ) { ok, err ->
            val ret = JSObject()
            ret.put("authenticated", ok)
            if (err != null) {
                ret.put("error", err)
            }
            invoke.resolve(ret)
        }
    }

    @Command
    fun ensureCameraPermission(invoke: Invoke) {
        val shouldRequest = runCatching {
            val args = invoke.getArgs()
            if (args.has("request") && !args.isNull("request")) {
                args.getBoolean("request", true)
            } else {
                true
            }
        }.getOrDefault(true)

        val granted = ContextCompat.checkSelfPermission(activity, Manifest.permission.CAMERA) ==
            PackageManager.PERMISSION_GRANTED
        if (granted) {
            val ret = JSObject()
            ret.put("granted", true)
            ret.put("permanentlyDenied", false)
            ret.put("canAskAgain", true)
            invoke.resolve(ret)
            return
        }

        if (!shouldRequest) {
            val cachedDenied = getPermissionState("camera") == PermissionState.DENIED
            val rationale = ActivityCompat.shouldShowRequestPermissionRationale(
                activity,
                Manifest.permission.CAMERA,
            )
            val permanentlyDenied = cachedDenied && !rationale
            val ret = JSObject()
            ret.put("granted", false)
            ret.put("permanentlyDenied", permanentlyDenied)
            ret.put("canAskAgain", !permanentlyDenied)
            invoke.resolve(ret)
            return
        }

        activity.runOnUiThread {
            runCatching {
                requestPermissionForAlias("camera", invoke, "onCameraPermissionResult")
            }.onFailure { err ->
                val ret = JSObject()
                ret.put("granted", false)
                ret.put("permanentlyDenied", false)
                ret.put("canAskAgain", true)
                ret.put("error", err.message ?: "Failed to request camera permission")
                invoke.resolve(ret)
            }
        }
    }

    @PermissionCallback
    fun onCameraPermissionResult(invoke: Invoke) {
        val granted = ContextCompat.checkSelfPermission(activity, Manifest.permission.CAMERA) ==
            PackageManager.PERMISSION_GRANTED
        val canAskAgain = !granted &&
            ActivityCompat.shouldShowRequestPermissionRationale(
                activity,
                Manifest.permission.CAMERA,
            )
        val permanentlyDenied = !granted && !canAskAgain
        val ret = JSObject()
        ret.put("granted", granted)
        ret.put("permanentlyDenied", permanentlyDenied)
        ret.put("canAskAgain", canAskAgain)
        invoke.resolve(ret)
    }

    @Command
    fun openAppSettings(invoke: Invoke) {
        activity.runOnUiThread {
            val opened = runCatching {
                val intent = Intent(
                    Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                    Uri.fromParts("package", activity.packageName, null),
                ).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                activity.startActivity(intent)
                true
            }.getOrDefault(false)
            val ret = JSObject()
            ret.put("opened", opened)
            invoke.resolve(ret)
        }
    }

    @Command
    fun isShortcutSupported(invoke: Invoke) {
        val sm = activity.getSystemService(ShortcutManager::class.java)
        val ret = JSObject()
        ret.put("supported", sm?.isRequestPinShortcutSupported == true)
        invoke.resolve(ret)
    }

    @Command
    fun pinAppShortcut(invoke: Invoke) {
        val args = invoke.parseArgs(PinShortcutArgs::class.java)
        val id = args.shortcutId.trim().ifEmpty {
            "kuku-app-${System.currentTimeMillis()}"
        }
        val iconBytes = args.iconBase64
            ?.takeIf { it.isNotBlank() }
            ?.let { raw ->
                runCatching {
                    Base64.decode(raw.substringAfter("base64,", raw), Base64.DEFAULT)
                }.getOrNull()
            }

        val accepted = KukuShortcutBridge.requestPinRemoteAppShortcut(
            context = activity,
            shortcutId = id,
            shortLabel = args.shortLabel.take(24).ifEmpty { "KuKu App" },
            launchSchemeUrl = args.launchSchemeUrl,
            iconPngBytes = iconBytes,
        )
        val ret = JSObject()
        ret.put("accepted", accepted)
        ret.put("shortcutId", id)
        invoke.resolve(ret)
    }

    @Command
    fun setAutoPipState(invoke: Invoke) {
        val args = invoke.parseArgs(ControllerPipArgs::class.java)
        KukuPipBridge.updateAutoPipState(activity, args.eligible, args.width, args.height)
        val ret = JSObject()
        ret.put("supported", KukuPipBridge.isPipSupported(activity))
        ret.put("allowed", KukuPipBridge.isPipPermissionAllowed(activity))
        invoke.resolve(ret)
    }

    @Command
    fun enterPipMode(invoke: Invoke) {
        val args = invoke.parseArgs(ControllerPipArgs::class.java)
        activity.runOnUiThread {
            val res = KukuPipBridge.enterPipNow(activity, args.width, args.height)
            val ret = JSObject()
            ret.put("entered", res.entered)
            ret.put("permissionRequired", res.permissionRequired)
            ret.put("supported", res.supported)
            invoke.resolve(ret)
        }
    }

    @Command
    fun getSystemClipboard(invoke: Invoke) {
        activity.runOnUiThread {
            val snap = KukuClipboardBridge.readSnapshot(activity)
            invoke.resolve(KukuClipboardBridge.snapshotToJs(snap))
        }
    }

    @Command
    fun setSystemClipboard(invoke: Invoke) {
        val text = invoke.parseArgs(ControllerClipboardArgs::class.java).text
        activity.runOnUiThread {
            val snap = KukuClipboardBridge.writeText(activity, text)
            invoke.resolve(KukuClipboardBridge.snapshotToJs(snap, ok = true))
        }
    }

    @Command
    fun exportFilesToDownloadsAndClipboard(invoke: Invoke) {
        KukuClipboardBridge.handleExportFilesToDownloadsAndClipboard(activity, invoke)
    }

    @Command
    fun sendWolMagicPacket(invoke: Invoke) {
        val args = runCatching { invoke.parseArgs(SendWolMagicPacketArgs::class.java) }
            .getOrElse {
                resolveWolResult(invoke, 0, false, emptySet())
                return
            }
        val rawMacs = args.macs.orEmpty()
        val seenMacKeys = LinkedHashSet<String>()
        val magicPackets = ArrayList<ByteArray>()
        for (raw in rawMacs) {
            val macBytes = parseWolMacBytes(raw) ?: continue
            val normalizedKey = macBytes.joinToString(":") { b ->
                "%02X".format(b.toInt() and 0xFF)
            }
            if (seenMacKeys.add(normalizedKey)) {
                magicPackets.add(buildWolMagicPacket(macBytes))
            }
        }
        if (magicPackets.isEmpty()) {
            resolveWolResult(invoke, 0, false, emptySet())
            return
        }

        val customBroadcasts = args.broadcastAddrs
            .orEmpty()
            .mapNotNull { parseIpv4Literal(it) }

        Thread({
            var packetsSent = 0
            var boundAnyPhysicalNetwork = false
            val uniqueDestStrings = LinkedHashSet<String>()

            runCatching {
                val cm = activity.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
                @Suppress("DEPRECATION")
                val networks = cm?.allNetworks ?: emptyArray()
                for (network in networks) {
                    val caps = cm?.getNetworkCapabilities(network) ?: continue
                    val isPhysicalLan = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN) &&
                        (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                            caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET))
                    if (!isPhysicalLan) continue

                    val destMap = LinkedHashMap<String, Inet4Address>()
                    val linkProps = cm.getLinkProperties(network)
                    if (linkProps != null) {
                        for (linkAddr in linkProps.linkAddresses) {
                            val addr = linkAddr.address
                            if (addr is Inet4Address && !addr.isLoopbackAddress) {
                                computeDirectedBroadcast(addr, linkAddr.prefixLength)?.let { bcast ->
                                    bcast.hostAddress?.let { host -> destMap[host] = bcast }
                                }
                            }
                        }
                    }
                    parseIpv4Literal("255.255.255.255")?.let { globalBcast ->
                        globalBcast.hostAddress?.let { host -> destMap[host] = globalBcast }
                    }
                    for (customAddr in customBroadcasts) {
                        customAddr.hostAddress?.let { host -> destMap[host] = customAddr }
                    }
                    if (destMap.isEmpty()) continue

                    var socket: DatagramSocket? = null
                    try {
                        socket = DatagramSocket()
                        network.bindSocket(socket)
                        socket.broadcast = true
                        boundAnyPhysicalNetwork = true
                        for (packet in magicPackets) {
                            for ((host, destAddr) in destMap) {
                                for (port in intArrayOf(9, 7)) {
                                    runCatching {
                                        val dp = DatagramPacket(packet, packet.size, destAddr, port)
                                        socket.send(dp)
                                        packetsSent++
                                        uniqueDestStrings.add("$host:$port")
                                    }
                                }
                            }
                        }
                    } catch (_: Exception) {
                        // Ignore per-network socket failures so other physical networks can succeed.
                    } finally {
                        runCatching { socket?.close() }
                    }
                }
            }

            resolveWolResult(invoke, packetsSent, boundAnyPhysicalNetwork, uniqueDestStrings)
        }, "kuku-wol-sender").start()
    }

    private fun resolveWolResult(
        invoke: Invoke,
        sent: Int,
        boundWifi: Boolean,
        destinations: Set<String>,
    ) {
        val ret = JSObject()
        ret.put("sent", sent)
        ret.put("boundWifi", boundWifi)
        val destArray = JSArray()
        for (dest in destinations) {
            destArray.put(dest)
        }
        ret.put("destinations", destArray)
        invoke.resolve(ret)
    }

    private fun parseWolMacBytes(raw: String): ByteArray? {
        val hex = raw.trim().replace(":", "").replace("-", "").replace(".", "")
        if (hex.length != 12) return null
        val out = ByteArray(6)
        for (i in 0 until 6) {
            val b = hex.substring(i * 2, i * 2 + 2).toIntOrNull(16) ?: return null
            out[i] = b.toByte()
        }
        return out
    }

    private fun buildWolMagicPacket(mac: ByteArray): ByteArray {
        val packet = ByteArray(102)
        for (i in 0 until 6) {
            packet[i] = 0xFF.toByte()
        }
        for (rep in 0 until 16) {
            System.arraycopy(mac, 0, packet, 6 + rep * 6, 6)
        }
        return packet
    }

    private fun parseIpv4Literal(raw: String): Inet4Address? {
        val clean = raw.trim()
        if (clean.isEmpty()) return null
        val parts = clean.split('.')
        if (parts.size != 4) return null
        val bytes = ByteArray(4)
        for (i in 0 until 4) {
            val octet = parts[i].toIntOrNull() ?: return null
            if (octet !in 0..255) return null
            bytes[i] = octet.toByte()
        }
        return runCatching { InetAddress.getByAddress(bytes) as? Inet4Address }.getOrNull()
    }

    private fun computeDirectedBroadcast(addr: Inet4Address, prefixLength: Int): Inet4Address? {
        if (prefixLength !in 1..30) return null
        val raw = addr.address
        val ipInt = ((raw[0].toInt() and 0xFF) shl 24) or
            ((raw[1].toInt() and 0xFF) shl 16) or
            ((raw[2].toInt() and 0xFF) shl 8) or
            (raw[3].toInt() and 0xFF)
        val mask = -1 shl (32 - prefixLength)
        val bcastInt = ipInt or mask.inv()
        val bcastBytes = byteArrayOf(
            ((bcastInt ushr 24) and 0xFF).toByte(),
            ((bcastInt ushr 16) and 0xFF).toByte(),
            ((bcastInt ushr 8) and 0xFF).toByte(),
            (bcastInt and 0xFF).toByte(),
        )
        return runCatching { InetAddress.getByAddress(bcastBytes) as? Inet4Address }.getOrNull()
    }
}
