package com.kukuvm.remote.agent

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.media.AudioManager
import android.media.projection.MediaProjectionConfig
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.BatteryManager
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.util.Base64
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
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
import com.kukuvm.remote.KukuKeyAttestationBridge
import com.kukuvm.remote.KukuPipBridge
import com.kukuvm.remote.KukuWindowInsetsBridge
import com.kukuvm.remote.LanMulticastLockManager
import java.io.File
import java.lang.ref.WeakReference

@InvokeArg
class AgentInstallArgs {
    lateinit var packageFiles: List<String>
}

@InvokeArg
class AgentSelfUpdateArgs {
    var apkPath: String = ""
}

@InvokeArg
class AgentExternalUrlArgs {
    var url: String = ""
}

@InvokeArg
class AgentWizardArgs {
    lateinit var step: String // "restricted_settings" | "accessibility" | "battery" | "autostart" | "harmony_pure_mode"
}

@InvokeArg
class BlackoutArgs {
    var enabled: Boolean = false
}

@InvokeArg
class AgentTouchArgs {
    var pointerId: Int = 0
    var phase: String = "down" // "down" | "move" | "up" | "cancel"
    var normX: Float = 0.5f
    var normY: Float = 0.5f
}

@InvokeArg
class AgentWheelScrollArgs {
    var anchorNormX: Float = 0.5f
    var anchorNormY: Float = 0.5f
    var deltaNormX: Float = 0f
    var deltaNormY: Float = 0f
}

@InvokeArg
class AgentNavArgs {
    var action: String = "back" // "back" | "home" | "recents" | "lock"
}

@InvokeArg
class AgentFrameArgs {
    var sinceSeq: Long = 0L
}

@InvokeArg
class AgentBitrateArgs {
    var bitrateBps: Int = 12_000_000
}

@InvokeArg
class AgentStreamShapeArgs {
    var maxShortEdge: Int? = null
    var fps: Int? = null
    var hevc: Boolean? = null
}

@InvokeArg
class AgentCaptureModeArgs {
    var h264: Boolean = true
}

@InvokeArg
class AgentClipboardArgs {
    var text: String = ""
}

@InvokeArg
class AgentLaunchAppArgs {
    var packageName: String = ""
}

@InvokeArg
class AgentVolumeArgs {
    var direction: Int = 1 // +1 raise, -1 lower
}

@InvokeArg
class AgentBarThemeArgs {
    var light: Boolean = false
}

@InvokeArg
class AgentScreenOrientationArgs {
    var orientation: String = "auto"
}

@InvokeArg
class AgentImmersiveBarsArgs {
    var immersive: Boolean = false
}

@InvokeArg
class AgentBiometricArgs {
    var title: String = ""
    var subtitle: String = ""
    var cancelText: String = ""
}

@InvokeArg
class AgentGuardSyncArgs {
    var activeCount: Int = 0
    var controllerName: String = ""
    var activityLabel: String = ""
    var overlayMode: String = "expanded"
    var standbyActive: Boolean = false
    var pendingRequestId: String = ""
    var pendingClientName: String = ""
    var pendingClientPlatform: String = ""
    var pendingPeerAddr: String = ""
    var pendingExpiresAtMs: Long = 0L
    var privacyShieldEnabled: Boolean = true
}

@InvokeArg
class AgentPipArgs {
    var eligible: Boolean = false
    var width: Int = 16
    var height: Int = 9
}

/**
 * Tauri 2 Android Agent Plugin (`com.kukuvm.remote.agent` & `.full`, `docs/08` §6.2).
 *
 * Powers Android-to-Android and Desktop/iOS-to-Android remote control with hardware
 * `MediaCodec` H.264/HEVC up to 120Hz streaming, 10-slot Accessibility multitouch,
 * smooth wheel scrolling, clipboard/app launch/volume/wake/lock, and hardware disconnect switches.
 */
@TauriPlugin(
    permissions = [
        Permission(strings = [Manifest.permission.CAMERA], alias = "camera"),
    ],
)
class KukuAgentPlugin(private val activity: Activity) : Plugin(activity) {

    override fun load(webView: WebView) {
        super.load(webView)
        activeActivityRef = WeakReference(activity)
        runCatching { activity.getExternalFilesDir("diagnostics")?.mkdirs() }
        KukuNativeBridge.ensureLoaded()
        KukuWindowInsetsBridge.attach(activity, webView)
        com.kukuvm.remote.KukuClipboardBridge.attach(activity)
        KukuAccessibilityService.registerEmergencyDisconnectListener(staticDisconnectListener)
        KukuAccessibilityService.registerApprovalDecisionListener(staticApprovalDecisionListener)
        LanMulticastLockManager.registerActivity(activity)
        com.kukuvm.remote.KukuNetworkTopologyMonitor.attach(activity)
        KukuKeyAttestationBridge.attach(activity)
        inspectReauthIntent(activity.intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        inspectReauthIntent(intent)
    }

    private fun inspectReauthIntent(intent: Intent?) {
        if (intent == null) return
        val wantsReauth = runCatching {
            intent.getBooleanExtra(KukuMediaProjectionService.EXTRA_REAUTH_CAPTURE, false)
        }.getOrDefault(false)
        if (wantsReauth) {
            runCatching { intent.removeExtra(KukuMediaProjectionService.EXTRA_REAUTH_CAPTURE) }
            pendingCaptureReauth.set(true)
        }
    }

    @Command
    fun setSystemBarTheme(invoke: Invoke) {
        val args = invoke.parseArgs(AgentBarThemeArgs::class.java)
        KukuWindowInsetsBridge.setSystemBarTheme(activity, args.light)
        invoke.resolve()
    }

    @Command
    fun setScreenOrientation(invoke: Invoke) {
        val args = invoke.parseArgs(AgentScreenOrientationArgs::class.java)
        val applied = KukuWindowInsetsBridge.setScreenOrientation(activity, args.orientation)
        val ret = JSObject()
        ret.put("supported", true)
        ret.put("orientation", applied)
        invoke.resolve(ret)
    }

    @Command
    fun setImmersiveSystemBars(invoke: Invoke) {
        val args = invoke.parseArgs(AgentImmersiveBarsArgs::class.java)
        KukuWindowInsetsBridge.setImmersiveSystemBars(activity, args.immersive)
        val ret = JSObject()
        ret.put("supported", true)
        ret.put("immersive", args.immersive)
        invoke.resolve(ret)
    }

    private var cachedBiometricAvailable: Boolean = false
    private var cachedBiometricCheckedAtMs: Long = 0L

    private fun queryBiometricCached(): Boolean {
        val now = android.os.SystemClock.elapsedRealtime()
        if (cachedBiometricCheckedAtMs == 0L || now - cachedBiometricCheckedAtMs >= 30_000L) {
            cachedBiometricAvailable = KukuBiometricBridge.isAvailable(activity)
            cachedBiometricCheckedAtMs = now
        }
        return cachedBiometricAvailable
    }

    @Command
    fun getAgentStatus(invoke: Invoke) {
        val svc = KukuAccessibilityService.instance
        val a11ySettingOn = OemKeepAliveHelper.isAccessibilityEnabledInSettings(activity)
        val pm = activity.getSystemService(Context.POWER_SERVICE) as? PowerManager
        val bm = activity.getSystemService(Context.BATTERY_SERVICE) as? BatteryManager
        val batteryPct = bm?.getIntProperty(BatteryManager.BATTERY_PROPERTY_CAPACITY)
            ?.takeIf { it in 0..100 }
        val capturingNow = KukuMediaProjectionService.isCapturing()
        val a11yNow = svc != null
        val screenOff = pm?.isInteractive == false
        val charging = bm?.isCharging == true
        val maxRefreshHz = KukuMediaProjectionService.queryMaxDisplayRefreshHz(activity)
        KukuNativeBridge.onAgentStatus(
            capturing = capturingNow,
            a11yGranted = a11yNow,
            screenOff = screenOff,
            batteryPercent = batteryPct ?: -1,
            charging = charging,
            maxRefreshHz = maxRefreshHz,
        )
        val ret = JSObject()
        ret.put("accessibilityEnabled", a11yNow)
        ret.put("accessibilityBound", svc != null)
        ret.put("accessibilitySettingOn", a11ySettingOn)
        ret.put("allFilesAccessGranted", OemKeepAliveHelper.isAllFilesAccessGranted(activity))
        ret.put("restrictedSettingsLikely", OemKeepAliveHelper.isRestrictedSettingsLikely(activity))
        ret.put("harmonyOsCompat", OemKeepAliveHelper.isHarmonyOsCompat())
        OemKeepAliveHelper.getHarmonyOsVersion()?.let { ver ->
            ret.put("harmonyOsVersion", ver)
        }
        ret.put("mediaProjectionActive", capturingNow)
        ret.put("h264Active", KukuMediaProjectionService.isH264Active())
        ret.put("audioCaptureActive", KukuMediaProjectionService.isAudioCaptureActive())
        ret.put("maxRefreshHz", maxRefreshHz)
        ret.put("batteryWhitelist", pm?.isIgnoringBatteryOptimizations(activity.packageName) == true)
        ret.put("biometricAvailable", queryBiometricCached())
        ret.put("manufacturer", Build.MANUFACTURER)
        ret.put("model", Build.MODEL)
        if (batteryPct != null) {
            ret.put("batteryPercent", batteryPct)
        }
        val pendingReason = pendingDisconnectReason.getAndSet(null)
        if (!pendingReason.isNullOrBlank()) {
            ret.put("pendingDisconnectReason", pendingReason)
        }
        if (pendingCaptureReauth.getAndSet(false)) {
            ret.put("pendingCaptureReauth", true)
        }
        val approvalDec = pendingApprovalDecision.getAndSet(null)
        if (approvalDec != null && approvalDec.first.isNotBlank()) {
            ret.put("pendingApprovalRequestId", approvalDec.first)
            ret.put("pendingApprovalAccepted", approvalDec.second)
        }
        invoke.resolve(ret)
    }

    @Command
    fun syncRemoteGuardState(invoke: Invoke) {
        val args = invoke.parseArgs(AgentGuardSyncArgs::class.java)
        SensitiveAppPrivacyShield.setEnabled(args.privacyShieldEnabled)
        KukuAccessibilityService.updateRemoteGuardState(
            count = args.activeCount,
            controllerName = args.controllerName,
            activityLabel = args.activityLabel,
            overlayMode = args.overlayMode,
            standbyActive = args.standbyActive,
            pendingRequestId = args.pendingRequestId,
            pendingClientName = args.pendingClientName,
            pendingClientPlatform = args.pendingClientPlatform,
            pendingExpiresAtMs = args.pendingExpiresAtMs,
        )
        KukuMediaProjectionService.updateLiveSessionNotice(
            args.activeCount,
            args.controllerName,
            args.activityLabel,
        )
        val ret = JSObject()
        val pendingReason = pendingDisconnectReason.getAndSet(null)
        if (!pendingReason.isNullOrBlank()) {
            ret.put("pendingDisconnectReason", pendingReason)
        }
        if (pendingCaptureReauth.getAndSet(false)) {
            ret.put("pendingCaptureReauth", true)
        }
        val approvalDec = pendingApprovalDecision.getAndSet(null)
        if (approvalDec != null && approvalDec.first.isNotBlank()) {
            ret.put("pendingApprovalRequestId", approvalDec.first)
            ret.put("pendingApprovalAccepted", approvalDec.second)
        }
        invoke.resolve(ret)
    }

    @Command
    fun requestScreenCapture(invoke: Invoke) {
        if (KukuMediaProjectionService.isCapturing()) {
            KukuMediaProjectionService.ensureAudioCapture()
            val ret = JSObject()
            ret.put("capturing", true)
            invoke.resolve(ret)
            return
        }
        val mpm = activity.getSystemService(Context.MEDIA_PROJECTION_SERVICE) as? MediaProjectionManager
        if (mpm == null) {
            invoke.reject("MediaProjectionManager unavailable on this device")
            return
        }
        val captureIntent = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            mpm.createScreenCaptureIntent(MediaProjectionConfig.createConfigForDefaultDisplay())
        } else {
            mpm.createScreenCaptureIntent()
        }
        startActivityForResult(invoke, captureIntent, "onMediaProjectionResult")
    }

    private fun requestOptionalCaptureRuntimePermissions() {
        val neededPerms = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(activity, Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            neededPerms.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (ContextCompat.checkSelfPermission(activity, Manifest.permission.RECORD_AUDIO) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            neededPerms.add(Manifest.permission.RECORD_AUDIO)
        }
        if (neededPerms.isEmpty()) return
        runCatching {
            ActivityCompat.requestPermissions(
                activity,
                neededPerms.toTypedArray(),
                1903,
            )
        }
        // Attach optional internal AudioPlaybackCapture automatically once the user accepts the
        // runtime RECORD_AUDIO sheet without requiring a second MediaProjection prompt.
        Thread({
            for (delayMs in longArrayOf(1200L, 2000L, 3000L)) {
                runCatching { Thread.sleep(delayMs) }
                if (!KukuMediaProjectionService.isCapturing() ||
                    KukuMediaProjectionService.isAudioCaptureActive()
                ) {
                    break
                }
                if (ContextCompat.checkSelfPermission(activity, Manifest.permission.RECORD_AUDIO) ==
                    PackageManager.PERMISSION_GRANTED
                ) {
                    KukuMediaProjectionService.ensureAudioCapture()
                    break
                }
            }
        }, "kuku-audio-perm-followup").apply {
            isDaemon = true
            start()
        }
    }

    @ActivityCallback
    private fun onMediaProjectionResult(invoke: Invoke, result: ActivityResult) {
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            val (capW, capH, capDpi) = KukuMediaProjectionService.computeCaptureBoundsForContext(activity)

            val svcIntent = Intent(activity, KukuMediaProjectionService::class.java).apply {
                action = KukuMediaProjectionService.ACTION_START
                putExtra(KukuMediaProjectionService.EXTRA_RESULT_CODE, result.resultCode)
                putExtra(KukuMediaProjectionService.EXTRA_RESULT_DATA, data)
                putExtra(KukuMediaProjectionService.EXTRA_WIDTH, capW)
                putExtra(KukuMediaProjectionService.EXTRA_HEIGHT, capH)
                putExtra(KukuMediaProjectionService.EXTRA_DPI, capDpi)
            }
            val startRes = runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    activity.startForegroundService(svcIntent)
                } else {
                    activity.startService(svcIntent)
                }
            }
            if (startRes.isFailure) {
                invoke.reject(startRes.exceptionOrNull()?.message ?: "failed to start screen capture service")
                return
            }
            activity.runOnUiThread {
                requestOptionalCaptureRuntimePermissions()
            }
            Thread {
                var waited = 0
                while (!KukuMediaProjectionService.isCapturing() && waited < 600) {
                    Thread.sleep(40)
                    waited += 40
                }
                val ret = JSObject()
                ret.put("capturing", KukuMediaProjectionService.isCapturing())
                invoke.resolve(ret)
            }.start()
        } else {
            invoke.reject("screen capture permission denied by user")
        }
    }

    @Command
    fun dispatchTouch(invoke: Invoke) {
        val svc = KukuAccessibilityService.instance
        if (svc == null) {
            invoke.reject("accessibility service not enabled")
            return
        }
        val args = invoke.parseArgs(AgentTouchArgs::class.java)
        val phase = when (args.phase.lowercase()) {
            "down" -> PointerPhase.DOWN
            "move" -> PointerPhase.MOVE
            "up" -> PointerPhase.UP
            "cancel" -> PointerPhase.CANCEL
            else -> PointerPhase.CANCEL
        }
        val ok = svc.dispatchNormalizedTouch(args.pointerId, phase, args.normX, args.normY)
        val ret = JSObject()
        ret.put("ok", ok)
        invoke.resolve(ret)
    }

    @Command
    fun dispatchWheelScroll(invoke: Invoke) {
        val svc = KukuAccessibilityService.instance
        if (svc == null) {
            invoke.reject("accessibility service not enabled")
            return
        }
        val args = invoke.parseArgs(AgentWheelScrollArgs::class.java)
        val ok = svc.dispatchNormalizedWheelScroll(
            args.anchorNormX,
            args.anchorNormY,
            args.deltaNormX,
            args.deltaNormY,
        )
        val ret = JSObject()
        ret.put("ok", ok)
        invoke.resolve(ret)
    }

    @Command
    fun performGlobalNav(invoke: Invoke) {
        val svc = KukuAccessibilityService.instance
        if (svc == null) {
            invoke.reject("accessibility service not enabled")
            return
        }
        val args = invoke.parseArgs(AgentNavArgs::class.java)
        val action = when (args.action.lowercase()) {
            "home" -> GlobalNavAction.HOME
            "recents" -> GlobalNavAction.RECENTS
            "lock" -> GlobalNavAction.LOCK_SCREEN
            "notifications" -> GlobalNavAction.NOTIFICATIONS
            else -> GlobalNavAction.BACK
        }
        val ok = svc.performNav(action)
        val ret = JSObject()
        ret.put("ok", ok)
        invoke.resolve(ret)
    }

    @Command
    fun adjustVolume(invoke: Invoke) {
        val args = invoke.parseArgs(AgentVolumeArgs::class.java)
        val am = activity.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val dir = if (args.direction >= 0) AudioManager.ADJUST_RAISE else AudioManager.ADJUST_LOWER
        am?.adjustVolume(dir, AudioManager.FLAG_SHOW_UI)
        val ret = JSObject()
        ret.put("ok", am != null)
        invoke.resolve(ret)
    }

    @Command
    fun wakeScreen(invoke: Invoke) {
        val pm = activity.getSystemService(Context.POWER_SERVICE) as? PowerManager
        @Suppress("DEPRECATION")
        val wl = pm?.newWakeLock(
            PowerManager.SCREEN_BRIGHT_WAKE_LOCK or PowerManager.ACQUIRE_CAUSES_WAKEUP,
            "kuku:remote_wake",
        )
        runCatching { wl?.acquire(3_000L) }
        val ret = JSObject()
        ret.put("ok", wl != null)
        invoke.resolve(ret)
    }

    @Command
    fun getSystemClipboard(invoke: Invoke) {
        activity.runOnUiThread {
            val snap = com.kukuvm.remote.KukuClipboardBridge.readSnapshot(activity)
            invoke.resolve(com.kukuvm.remote.KukuClipboardBridge.snapshotToJs(snap))
        }
    }

    @Command
    fun setSystemClipboard(invoke: Invoke) {
        val text = invoke.parseArgs(AgentClipboardArgs::class.java).text
        activity.runOnUiThread {
            val snap = com.kukuvm.remote.KukuClipboardBridge.writeText(activity, text)
            invoke.resolve(com.kukuvm.remote.KukuClipboardBridge.snapshotToJs(snap, ok = true))
        }
    }

    @Command
    fun exportFilesToDownloadsAndClipboard(invoke: Invoke) {
        com.kukuvm.remote.KukuClipboardBridge.handleExportFilesToDownloadsAndClipboard(activity, invoke)
    }

    @Command
    fun listInstalledApps(invoke: Invoke) {
        val pm = activity.packageManager
        val intent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        val resolved = runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.queryIntentActivities(intent, PackageManager.ResolveInfoFlags.of(0L))
            } else {
                @Suppress("DEPRECATION")
                pm.queryIntentActivities(intent, 0)
            }
        }.getOrDefault(emptyList())

        val arr = JSArray()
        val seen = HashSet<String>()
        for (ri in resolved) {
            val pkg = ri.activityInfo?.packageName ?: continue
            if (!seen.add(pkg)) continue
            val label = runCatching { ri.loadLabel(pm).toString() }.getOrDefault(pkg)
            val appInfo = ri.activityInfo?.applicationInfo
            @Suppress("DEPRECATION")
            val legacyGameFlag = appInfo != null && (appInfo.flags and ApplicationInfo.FLAG_IS_GAME) != 0
            val isGame = appInfo != null &&
                (appInfo.category == ApplicationInfo.CATEGORY_GAME || legacyGameFlag)
            val versionName = runCatching {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.getPackageInfo(pkg, PackageManager.PackageInfoFlags.of(0L)).versionName
                } else {
                    @Suppress("DEPRECATION")
                    pm.getPackageInfo(pkg, 0).versionName
                }
            }.getOrNull().orEmpty()
            val item = JSObject()
            item.put("packageName", pkg)
            item.put("label", label)
            item.put("versionName", versionName.ifBlank { "1.0" })
            item.put("isGame", isGame)
            item.put("recommendedOrientation", if (isGame) "landscape" else "portrait")
            arr.put(item)
        }
        val ret = JSObject()
        ret.put("apps", arr)
        invoke.resolve(ret)
    }

    @Command
    fun launchApp(invoke: Invoke) {
        val pkg = invoke.parseArgs(AgentLaunchAppArgs::class.java).packageName.trim()
        if (pkg.isEmpty()) {
            invoke.reject("empty package name")
            return
        }
        val launch = activity.packageManager.getLaunchIntentForPackage(pkg)
        if (launch == null) {
            invoke.reject("app '$pkg' is not launchable")
            return
        }
        launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        runCatching {
            activity.startActivity(launch)
            val ret = JSObject()
            ret.put("detail", "launched $pkg")
            invoke.resolve(ret)
        }.onFailure { err ->
            invoke.reject(err.message ?: "failed to launch $pkg")
        }
    }

    @Command
    fun getLatestH264Frame(invoke: Invoke) {
        val args = invoke.parseArgs(AgentFrameArgs::class.java)
        val ret = JSObject()
        ret.put("capturing", KukuMediaProjectionService.isCapturing())
        ret.put("h264Active", KukuMediaProjectionService.isH264Active())
        val unit = KukuMediaProjectionService.popNextH264Frame(args.sinceSeq)
        if (unit != null) {
            ret.put("seq", unit.seq)
            ret.put("width", unit.width)
            ret.put("height", unit.height)
            ret.put("keyframe", unit.keyframe)
            ret.put("hevc", unit.isHevc)
            ret.put("annexBBase64", Base64.encodeToString(unit.annexB, Base64.NO_WRAP))
        } else {
            ret.put("seq", KukuMediaProjectionService.latestH264Seq())
        }
        val audioChunks = KukuMediaProjectionService.drainAudioPcm24k(4)
        if (audioChunks.isNotEmpty()) {
            val arr = JSArray()
            for (c in audioChunks) {
                arr.put(Base64.encodeToString(c, Base64.NO_WRAP))
            }
            ret.put("audioPcmBase64", arr)
        }
        invoke.resolve(ret)
    }

    @Command
    fun requestH264Keyframe(invoke: Invoke) {
        KukuMediaProjectionService.requestSyncFrame()
        invoke.resolve()
    }

    @Command
    fun setH264Bitrate(invoke: Invoke) {
        val bps = invoke.parseArgs(AgentBitrateArgs::class.java).bitrateBps
        KukuMediaProjectionService.setBitrate(bps)
        invoke.resolve()
    }

    @Command
    fun setStreamShape(invoke: Invoke) {
        val args = invoke.parseArgs(AgentStreamShapeArgs::class.java)
        KukuMediaProjectionService.setStreamShape(args.maxShortEdge, args.fps, args.hevc)
        invoke.resolve()
    }

    @Command
    fun setCaptureMode(invoke: Invoke) {
        val h264 = invoke.parseArgs(AgentCaptureModeArgs::class.java).h264
        KukuMediaProjectionService.setCaptureMode(h264)
        invoke.resolve()
    }

    @Command
    fun getLatestFrame(invoke: Invoke) {
        val args = invoke.parseArgs(AgentFrameArgs::class.java)
        val seq = KukuMediaProjectionService.latestFrameSeq()
        val ret = JSObject()
        ret.put("capturing", KukuMediaProjectionService.isCapturing())
        ret.put("h264Active", KukuMediaProjectionService.isH264Active())
        ret.put("seq", seq)
        if (seq > args.sinceSeq) {
            val snap = KukuMediaProjectionService.snapshotLatestFrame()
            if (snap != null) {
                ret.put("width", snap.second)
                ret.put("height", snap.third)
                ret.put("rgbaBase64", Base64.encodeToString(snap.first, Base64.NO_WRAP))
            }
        }
        invoke.resolve(ret)
    }

    @Command
    fun setBlackoutKeepAwake(invoke: Invoke) {
        val enabled = invoke.parseArgs(BlackoutArgs::class.java).enabled
        if (enabled) {
            KukuAccessibilityService.instance?.setBlackoutOverlayEnabled(false)
            invoke.reject(
                "CAPABILITY_UNSUPPORTED: Android 系统录屏无法排除本地黑屏遮罩，手机被控端暂不支持隐私防窥黑屏",
            )
            return
        }
        KukuAccessibilityService.instance?.setBlackoutOverlayEnabled(false)
        val ret = JSObject()
        ret.put("enabled", false)
        invoke.resolve(ret)
    }

    @Command
    fun installSplitPackages(invoke: Invoke) {
        val args = invoke.parseArgs(AgentInstallArgs::class.java)
        val files = args.packageFiles.map { File(it) }
        KukuPackageInstallerBridge.installFiles(activity, files) { ok, msg ->
            if (ok) {
                val ret = JSObject()
                ret.put("detail", msg)
                invoke.resolve(ret)
            } else {
                invoke.reject(msg)
            }
        }
    }

    @Command
    fun installApk(invoke: Invoke) {
        activeActivityRef = WeakReference(activity)
        val rawPath = invoke.parseArgs(AgentSelfUpdateArgs::class.java).apkPath.trim()
        if (rawPath.isEmpty()) {
            invoke.reject("Empty APK path")
            return
        }
        val apkFile = File(rawPath)
        if (!apkFile.isFile || apkFile.length() < 4096L) {
            invoke.reject("Update APK missing or incomplete: $rawPath")
            return
        }

        when (val sigCheck = verifySelfMatchesOfficialArchive(apkFile)) {
            is ArchiveSigCheck.Verified -> Unit
            is ArchiveSigCheck.ParserUnavailable -> {
                android.util.Log.w(
                    "KukuAgentPlugin",
                    "Archive signature parser unavailable (${sigCheck.reason}); deferring verification to Android PackageInstaller",
                )
            }
            is ArchiveSigCheck.Mismatch -> {
                android.util.Log.e(
                    "KukuAgentPlugin",
                    "Rejected self-update APK (${sigCheck.reason})",
                )
                runCatching { apkFile.delete() }
                // Let Rust `ops.rs` (`fail_update_and_silent_flash_exit`) own the clean exit
                // after logging `ota.android` / `ota.failed` and writing `mark_clean_process_exit`.
                invoke.reject("UPDATE_INSTALL_FAILED: ${sigCheck.reason}")
                return
            }
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            !activity.packageManager.canRequestPackageInstalls()
        ) {
            pendingSelfUpdateApk = apkFile
            activity.runOnUiThread {
                val openedSettings = runCatching {
                    val permIntent = Intent(
                        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                        Uri.parse("package:${activity.packageName}"),
                    )
                    startActivityForResult(invoke, permIntent, "onUnknownSourcesResult")
                    true
                }.getOrElse {
                    runCatching {
                        val fallbackIntent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)
                        startActivityForResult(invoke, fallbackIntent, "onUnknownSourcesResult")
                        true
                    }.getOrDefault(false)
                }
                if (!openedSettings) {
                    pendingSelfUpdateApk = null
                    invoke.reject("UNKNOWN_SOURCES_REQUIRED: Unable to open unknown app sources settings")
                }
            }
            return
        }

        launchSelfUpdateUi(apkFile, invoke)
    }

    @ActivityCallback
    private fun onUnknownSourcesResult(invoke: Invoke, result: ActivityResult) {
        val _unused = result
        val target = pendingSelfUpdateApk
        pendingSelfUpdateApk = null
        if (target == null || !target.isFile) {
            invoke.reject("UNKNOWN_SOURCES_REQUIRED: Pending update APK no longer available")
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
            !activity.packageManager.canRequestPackageInstalls()
        ) {
            invoke.reject("UNKNOWN_SOURCES_REQUIRED: Unknown app installation permission not granted")
            return
        }
        launchSelfUpdateUi(target, invoke)
    }

    private fun resolveShareableApkUri(apkFile: File): Pair<Uri, File> {
        val authority = "${activity.packageName}.fileprovider"
        runCatching {
            return FileProvider.getUriForFile(activity, authority, apkFile) to apkFile
        }
        val stagingDir = File(activity.cacheDir, "updates").apply { mkdirs() }
        val stagedFile = File(stagingDir, apkFile.name.ifBlank { "kuku-remote-update.apk" })
        runCatching {
            stagingDir.listFiles()?.forEach { f ->
                if (f.isFile && f.name != stagedFile.name && f.name.endsWith(".apk", ignoreCase = true)) {
                    f.delete()
                }
            }
        }
        if (stagedFile.absolutePath != apkFile.absolutePath) {
            apkFile.copyTo(stagedFile, overwrite = true)
        }
        return FileProvider.getUriForFile(activity, authority, stagedFile) to stagedFile
    }

    private fun launchSelfUpdateUi(apkFile: File, invoke: Invoke) {
        // Perform FileProvider staging copy and PackageInstaller session streaming off the UI
        // thread so large APK updates never trigger an ANR on HarmonyOS / Android 10+.
        Thread({
            runCatching {
                val (contentUri, stagedFile) = resolveShareableApkUri(apkFile)
                val installIntent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(contentUri, "application/vnd.android.package-archive")
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    putExtra(Intent.EXTRA_NOT_UNKNOWN_SOURCE, true)
                    putExtra(Intent.EXTRA_RETURN_RESULT, false)
                }
                // Prefer AOSP/Google system package installers ahead of OEM stores, and exclude
                // KuKu's own MainActivity `.apk` intent filter so self-updates never loop or
                // show a chooser containing our own app.
                val preferredInstallers = listOf(
                    "com.google.android.packageinstaller",
                    "com.android.packageinstaller",
                    "com.huawei.appmarket",
                    "com.hihonor.appmarket",
                )
                @Suppress("DEPRECATION")
                val nonSelfHandlers = activity.packageManager
                    .queryIntentActivities(installIntent, 0)
                    .mapNotNull { it.activityInfo }
                    .filter { it.packageName != activity.packageName }
                val targetInstallerPkg = preferredInstallers.firstOrNull { pref ->
                    nonSelfHandlers.any { it.packageName == pref }
                } ?: nonSelfHandlers.firstOrNull { info ->
                    (info.applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_SYSTEM) != 0
                }?.packageName ?: nonSelfHandlers.firstOrNull()?.packageName

                val launchedView = if (targetInstallerPkg != null) {
                    installIntent.setPackage(targetInstallerPkg)
                    runCatching {
                        activity.runOnUiThread { activity.startActivity(installIntent) }
                        true
                    }.getOrElse {
                        KukuPackageInstallerBridge.installStagedPackage(activity, stagedFile)
                        true
                    }
                } else {
                    KukuPackageInstallerBridge.installStagedPackage(activity, stagedFile)
                    true
                }
                val ret = JSObject()
                ret.put("launched", launchedView)
                ret.put("apkPath", stagedFile.absolutePath)
                invoke.resolve(ret)
            }.onFailure { err ->
                invoke.reject(err.message ?: "Failed to launch Android package installer")
            }
        }, "kuku-agent-ota-launch").apply { isDaemon = true }.start()
    }

    @Command
    fun openExternalUrl(invoke: Invoke) {
        val clean = invoke.parseArgs(AgentExternalUrlArgs::class.java).url.trim()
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
    fun openPermissionWizard(invoke: Invoke) {
        val args = invoke.parseArgs(AgentWizardArgs::class.java)
        val opened = when (args.step) {
            "restricted_settings" -> OemKeepAliveHelper.openAppDetailsForRestrictedSettings(activity)
            "accessibility" -> OemKeepAliveHelper.openAccessibilitySettings(activity)
            "battery" -> OemKeepAliveHelper.requestIgnoreBatteryOptimizations(activity)
            "autostart" -> OemKeepAliveHelper.openOemAutoStartSettings(activity)
            "harmony_pure_mode" -> OemKeepAliveHelper.openHarmonyPureModeSettings(activity)
            "all_files" -> OemKeepAliveHelper.openAllFilesAccessSettings(activity)
            else -> OemKeepAliveHelper.openAccessibilitySettings(activity)
        }
        val ret = JSObject()
        ret.put("opened", opened)
        invoke.resolve(ret)
    }

    @Command
    fun checkBiometric(invoke: Invoke) {
        val ret = JSObject()
        ret.put("available", KukuBiometricBridge.isAvailable(activity))
        invoke.resolve(ret)
    }

    @Command
    fun authenticateBiometric(invoke: Invoke) {
        val args = invoke.parseArgs(AgentBiometricArgs::class.java)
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
    fun setAutoPipState(invoke: Invoke) {
        val args = invoke.parseArgs(AgentPipArgs::class.java)
        KukuPipBridge.updateAutoPipState(activity, args.eligible, args.width, args.height)
        val ret = JSObject()
        ret.put("supported", KukuPipBridge.isPipSupported(activity))
        ret.put("allowed", KukuPipBridge.isPipPermissionAllowed(activity))
        invoke.resolve(ret)
    }

    private fun certDigestsSha256(pkgInfo: android.content.pm.PackageInfo?): Set<String> {
        if (pkgInfo == null) return emptySet()
        val md = java.security.MessageDigest.getInstance("SHA-256")
        val rawSigners = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val sInfo = pkgInfo.signingInfo
            val modern = sInfo?.apkContentsSigners?.takeIf { it.isNotEmpty() }
                ?: sInfo?.signingCertificateHistory?.takeIf { it.isNotEmpty() }
            modern ?: @Suppress("DEPRECATION") pkgInfo.signatures
        } else {
            @Suppress("DEPRECATION")
            pkgInfo.signatures
        }
        if (rawSigners.isNullOrEmpty()) return emptySet()
        val digests = HashSet<String>(rawSigners.size)
        for (sig in rawSigners) {
            val bytes = runCatching { sig.toByteArray() }.getOrNull() ?: return emptySet()
            digests.add(md.digest(bytes).joinToString("") { "%02x".format(it) })
        }
        return digests
    }

    private sealed class ArchiveSigCheck {
        data object Verified : ArchiveSigCheck()
        data class Mismatch(val reason: String) : ArchiveSigCheck()
        data class ParserUnavailable(val reason: String) : ArchiveSigCheck()
    }

    private fun extractJarV1CertDigestsSha256(apkFile: File): Set<String> {
        return runCatching {
            val md = java.security.MessageDigest.getInstance("SHA-256")
            val digests = HashSet<String>()
            java.util.jar.JarFile(apkFile, true).use { jar ->
                val manifestEntry = jar.getJarEntry("AndroidManifest.xml") ?: return emptySet()
                jar.getInputStream(manifestEntry).use { input ->
                    val buf = ByteArray(8192)
                    while (input.read(buf) >= 0) {
                        // Drain entry so JarFile populates and verifies v1 certificates.
                    }
                }
                val signers = manifestEntry.codeSigners ?: return emptySet()
                for (signer in signers) {
                    val leaf = signer.signerCertPath.certificates.firstOrNull() ?: return emptySet()
                    val encoded = runCatching { leaf.encoded }.getOrNull() ?: return emptySet()
                    digests.add(md.digest(encoded).joinToString("") { "%02x".format(it) })
                }
            }
            digests
        }.getOrDefault(emptySet())
    }

    private fun readSelfPackageInfoAndDigests(): Pair<String?, Set<String>> {
        val pm = activity.packageManager
        val pkgName = activity.packageName
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            @Suppress("DEPRECATION")
            val modernInfo = runCatching {
                pm.getPackageInfo(pkgName, PackageManager.GET_SIGNING_CERTIFICATES)
            }.getOrNull()
            val modernDigests = certDigestsSha256(modernInfo)
            if (modernDigests.isNotEmpty()) {
                return (modernInfo?.packageName ?: pkgName) to modernDigests
            }
        }
        @Suppress("DEPRECATION")
        val legacyInfo = runCatching {
            pm.getPackageInfo(pkgName, PackageManager.GET_SIGNATURES)
        }.getOrNull()
        return (legacyInfo?.packageName ?: pkgName) to certDigestsSha256(legacyInfo)
    }

    private fun readArchivePackageInfoAndDigests(apkFile: File): Pair<String?, Set<String>> {
        val pm = activity.packageManager
        val path = apkFile.absolutePath
        var archivePkgName: String? = null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            @Suppress("DEPRECATION")
            val modernInfo = runCatching {
                pm.getPackageArchiveInfo(path, PackageManager.GET_SIGNING_CERTIFICATES)
            }.getOrNull()
            if (modernInfo != null) {
                archivePkgName = modernInfo.packageName?.takeIf { it.isNotBlank() }
                val modernDigests = certDigestsSha256(modernInfo)
                if (modernDigests.isNotEmpty()) {
                    return archivePkgName to modernDigests
                }
            }
        }
        @Suppress("DEPRECATION")
        val legacyInfo = runCatching {
            pm.getPackageArchiveInfo(path, PackageManager.GET_SIGNATURES)
        }.getOrNull()
        if (legacyInfo != null) {
            archivePkgName = archivePkgName ?: legacyInfo.packageName?.takeIf { it.isNotBlank() }
            val legacyDigests = certDigestsSha256(legacyInfo)
            if (legacyDigests.isNotEmpty()) {
                return archivePkgName to legacyDigests
            }
        }
        if (archivePkgName == null) {
            @Suppress("DEPRECATION")
            archivePkgName = runCatching {
                pm.getPackageArchiveInfo(path, 0)?.packageName?.takeIf { it.isNotBlank() }
            }.getOrNull()
        }
        // HarmonyOS 4.0 / Android 10 `HwPackageParser` can return null or empty signers for
        // modern compileSdk=36 / v3-signed archives; fall back to JAR v1 certificate verification.
        val jarDigests = extractJarV1CertDigestsSha256(apkFile)
        return archivePkgName to jarDigests
    }

    private fun verifySelfMatchesOfficialArchive(apkFile: File): ArchiveSigCheck {
        val (selfPkgName, selfDigests) = readSelfPackageInfoAndDigests()
        val (archivePkgName, archiveDigests) = readArchivePackageInfoAndDigests(apkFile)
        val expectedPkg = selfPkgName?.takeIf { it.isNotBlank() } ?: activity.packageName
        if (!archivePkgName.isNullOrBlank() && archivePkgName != expectedPkg) {
            return ArchiveSigCheck.Mismatch("package_mismatch:$archivePkgName")
        }
        if (selfDigests.isNotEmpty() && archiveDigests.isNotEmpty()) {
            return if (archiveDigests == selfDigests) {
                ArchiveSigCheck.Verified
            } else {
                ArchiveSigCheck.Mismatch("cert_digest_mismatch")
            }
        }
        return ArchiveSigCheck.ParserUnavailable(
            "self=${selfDigests.size},archive=${archiveDigests.size},archivePkg=${archivePkgName ?: "null"}",
        )
    }

    @Command
    fun enterPipMode(invoke: Invoke) {
        val args = invoke.parseArgs(AgentPipArgs::class.java)
        activity.runOnUiThread {
            val res = KukuPipBridge.enterPipNow(activity, args.width, args.height)
            val ret = JSObject()
            ret.put("entered", res.entered)
            ret.put("permissionRequired", res.permissionRequired)
            ret.put("supported", res.supported)
            invoke.resolve(ret)
        }
    }

    companion object {
        private val pendingDisconnectReason = java.util.concurrent.atomic.AtomicReference<String?>(null)
        private val pendingCaptureReauth = java.util.concurrent.atomic.AtomicBoolean(false)
        private val pendingApprovalDecision =
            java.util.concurrent.atomic.AtomicReference<Pair<String, Boolean>?>(null)
        private val staticDisconnectListener: (String) -> Unit = { reason ->
            pendingDisconnectReason.set(reason)
        }
        private val staticApprovalDecisionListener: (String, Boolean) -> Unit = { reqId, accepted ->
            pendingApprovalDecision.set(reqId to accepted)
        }
        @Volatile
        private var pendingSelfUpdateApk: File? = null
        @Volatile
        private var activeActivityRef: WeakReference<Activity>? = null

        fun activeActivity(): Activity? = activeActivityRef?.get()
    }
}
