package com.kukuvm.remote

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.database.ContentObserver
import android.graphics.Color
import android.graphics.Rect
import android.hardware.SensorManager
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.speech.RecognitionListener
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.util.DisplayMetrics
import android.view.HapticFeedbackConstants
import android.view.OrientationEventListener
import android.view.Surface
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.lang.ref.WeakReference
import kotlin.math.roundToInt

/**
 * Bridges real Android Edge-to-Edge WindowInsets (status bar, display cutout,
 * navigation bar, and soft keyboard IME height) to CSS variables `--kuku-safe-*`
 * & `--kuku-ime-bottom` on `<html>`, firing `'kuku-ime-inset'` events so floating
 * input docks track the soft keyboard instantaneously.
 *
 * Also coordinates native `Activity.requestedOrientation`, transient immersive
 * system bars, zero-permission tactile haptics (`View.performHapticFeedback`), and
 * API 29+ system edge-back gesture exclusion rects (`window.__KUKU_ANDROID_UI__`)
 * across all Android flavors (`controller`, `agent`, `full`) and HarmonyOS 4.x.
 */
object KukuWindowInsetsBridge {
    private const val JS_INTERFACE_NAME = "__KUKU_ANDROID_UI__"
    private const val GESTURE_EXCLUSION_MARGIN_DP = 14f
    private const val MAX_GESTURE_EXCLUSION_VERTICAL_SPAN_DP = 180f
    private const val DEFAULT_STAGE_EDGE_EXCLUSION_DP = 48f

    internal data class ExclusionRectDp(
        val leftDp: Int,
        val topDp: Int,
        val widthDp: Int,
        val heightDp: Int,
    )

    internal fun computeEffectiveGestureExclusionRects(
        viewW: Int,
        viewH: Int,
        density: Float,
        immersiveActive: Boolean,
        sysGestureLeftPx: Int,
        sysGestureRightPx: Int,
        jsExclusionRectDp: ExclusionRectDp?,
    ): List<Rect> {
        if (viewW <= 0 || viewH <= 0) {
            return emptyList()
        }
        val safeDensity = density.coerceAtLeast(1f)
        val marginPx = (GESTURE_EXCLUSION_MARGIN_DP * safeDensity).roundToInt()
        val rects = ArrayList<Rect>(3)

        if (immersiveActive) {
            // In sticky immersive fullscreen stage (`BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE` + hidden
            // system bars), Android lifts the 200dp vertical gesture-exclusion cap so full-height
            // left/right strips keep edge buttons clickable while top/bottom swipes still reveal bars.
            val maxBandPx = (viewW / 4).coerceAtLeast(1)
            val minBandPx = (DEFAULT_STAGE_EDGE_EXCLUSION_DP * safeDensity).roundToInt()
            val leftBandPx = maxOf(sysGestureLeftPx.coerceAtLeast(0) + marginPx, minBandPx)
                .coerceIn(1, maxBandPx)
            val rightBandPx = maxOf(sysGestureRightPx.coerceAtLeast(0) + marginPx, minBandPx)
                .coerceIn(1, maxBandPx)
            rects.add(Rect(0, 0, leftBandPx, viewH))
            rects.add(Rect((viewW - rightBandPx).coerceAtLeast(0), 0, viewW, viewH))
        }

        if (jsExclusionRectDp != null && jsExclusionRectDp.widthDp > 0 && jsExclusionRectDp.heightDp > 0) {
            val maxSpanPx = (MAX_GESTURE_EXCLUSION_VERTICAL_SPAN_DP * safeDensity)
                .roundToInt()
                .coerceAtLeast(1)
            val rawLeft = (jsExclusionRectDp.leftDp * safeDensity).roundToInt() - marginPx
            var rawTop = (jsExclusionRectDp.topDp * safeDensity).roundToInt() - marginPx
            val rawRight = ((jsExclusionRectDp.leftDp + jsExclusionRectDp.widthDp) * safeDensity).roundToInt() + marginPx
            var rawBottom = ((jsExclusionRectDp.topDp + jsExclusionRectDp.heightDp) * safeDensity).roundToInt() + marginPx

            if (rawBottom - rawTop > maxSpanPx) {
                val centerY = (rawTop + rawBottom) / 2
                rawTop = centerY - (maxSpanPx / 2)
                rawBottom = rawTop + maxSpanPx
            }

            val l = rawLeft.coerceIn(0, viewW)
            val t = rawTop.coerceIn(0, viewH)
            val r = rawRight.coerceIn(0, viewW)
            val b = rawBottom.coerceIn(0, viewH)
            if (r > l && b > t) {
                rects.add(Rect(l, t, r, b))
            }
        }
        return rects
    }

    private data class PhysicalDisplayMetrics(
        val width: Int,
        val height: Int,
        val webViewWidth: Int,
        val webViewHeight: Int,
        val density: Float,
    )

    private fun resolveWindowManager(webView: WebView): WindowManager? {
        return attachedActivityRef?.get()?.windowManager
            ?: (webView.context as? Activity)?.windowManager
            ?: (webView.context.getSystemService(Context.WINDOW_SERVICE) as? WindowManager)
    }

    private fun readPhysicalDisplayMetrics(webView: WebView): PhysicalDisplayMetrics {
        val resDm = webView.resources.displayMetrics
        val density = if (resDm.density > 0f) resDm.density else 1f
        var screenW = 0
        var screenH = 0
        runCatching {
            val wm = resolveWindowManager(webView)
            if (wm != null) {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val bounds = wm.maximumWindowMetrics.bounds
                    screenW = bounds.width()
                    screenH = bounds.height()
                } else {
                    val dm = DisplayMetrics()
                    @Suppress("DEPRECATION")
                    wm.defaultDisplay?.getRealMetrics(dm)
                    screenW = dm.widthPixels
                    screenH = dm.heightPixels
                }
            }
        }
        if (screenW <= 0 || screenH <= 0) {
            screenW = resDm.widthPixels.coerceAtLeast(0)
            screenH = resDm.heightPixels.coerceAtLeast(0)
        }
        return PhysicalDisplayMetrics(
            width = screenW.coerceAtLeast(0),
            height = screenH.coerceAtLeast(0),
            webViewWidth = webView.width.coerceAtLeast(0),
            webViewHeight = webView.height.coerceAtLeast(0),
            density = density,
        )
    }

    private fun buildPhysicalScreenJsAssign(m: PhysicalDisplayMetrics): String {
        return "window.__KUKU_PHYSICAL_SCREEN__={width:${m.width},height:${m.height},webViewWidth:${m.webViewWidth},webViewHeight:${m.webViewHeight},density:${m.density}};"
    }

    private fun pushPhysicalScreenToJs(webView: WebView) {
        webView.post {
            if (!webView.isAttachedToWindow) return@post
            val phys = readPhysicalDisplayMetrics(webView)
            webView.evaluateJavascript(buildPhysicalScreenJsAssign(phys), null)
        }
    }

    @Volatile
    private var attachedWebViewRef: WeakReference<WebView>? = null

    @Volatile
    private var jsBridgeWebViewRef: WeakReference<WebView>? = null

    @Volatile
    private var latestExclusionRectDp: ExclusionRectDp? = null

    @Volatile
    private var lastSystemGestureLeftPx: Int = 0

    @Volatile
    private var lastSystemGestureRightPx: Int = 0

    private val attachedWebView: WebView?
        get() = attachedWebViewRef?.get()

    @Volatile
    private var immersiveActive: Boolean = false

    @Volatile
    private var lightSystemBars: Boolean = false

    private enum class PhysicalBucket {
        UNKNOWN,
        PORTRAIT_0,
        LANDSCAPE_90,
        LANDSCAPE_NEG_90,
    }

    private enum class OrientationControlMode {
        AUTO,
        TEMP_LANDSCAPE,
        TEMP_PORTRAIT,
        LOCKED_LANDSCAPE,
        LOCKED_PORTRAIT,
    }

    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private var attachedActivityRef: WeakReference<Activity>? = null

    @Volatile
    private var currentPhysicalBucket: PhysicalBucket = PhysicalBucket.UNKNOWN

    @Volatile
    private var desiredOrientationMode: OrientationControlMode = OrientationControlMode.AUTO

    @Volatile
    private var tempOverrideInitialBucket: PhysicalBucket = PhysicalBucket.UNKNOWN

    @Volatile
    private var lastObservedDisplayRotation: Int = -1

    @Volatile
    private var lastIsNaturalLandscape: Boolean = false

    @Volatile
    private var orientationGeneration: Int = 0

    private var orientationEventListener: OrientationEventListener? = null
    private var orientationListenerContextRef: WeakReference<Context>? = null
    private var displayListener: DisplayManager.DisplayListener? = null
    private var autoRotateSettingObserver: ContentObserver? = null
    private var pendingSensorAssistRunnable: Runnable? = null

    private fun getDisplayRotationCompat(activity: Activity): Int {
        return runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                activity.display?.rotation ?: Surface.ROTATION_0
            } else {
                @Suppress("DEPRECATION")
                activity.windowManager.defaultDisplay.rotation
            }
        }.getOrDefault(Surface.ROTATION_0)
    }

    private fun isSystemAutoRotateEnabled(context: Context): Boolean {
        return runCatching {
            Settings.System.getInt(
                context.contentResolver,
                Settings.System.ACCELEROMETER_ROTATION,
                0,
            ) == 1
        }.getOrDefault(false)
    }

    private fun isNaturalLandscape(activity: Activity): Boolean {
        val rot = getDisplayRotationCompat(activity)
        var width = 0
        var height = 0
        runCatching {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val bounds = activity.windowManager.maximumWindowMetrics.bounds
                width = bounds.width()
                height = bounds.height()
            } else {
                val dm = DisplayMetrics()
                @Suppress("DEPRECATION")
                activity.windowManager.defaultDisplay?.getRealMetrics(dm)
                width = dm.widthPixels
                height = dm.heightPixels
            }
        }
        if (width <= 0 || height <= 0) {
            val dm = activity.resources.displayMetrics
            width = dm.widthPixels
            height = dm.heightPixels
        }
        if (width <= 0 || height <= 0 || width == height) return false
        return if (rot == Surface.ROTATION_0 || rot == Surface.ROTATION_180) {
            width > height
        } else {
            height > width
        }
    }

    /**
     * Maps `OrientationEventListener` clockwise degrees `[0..359]` from the device's natural
     * orientation into hysteresis-stabilized physical buckets:
     * - Portrait-natural devices (phones):
     *   - `0°` -> `PORTRAIT_0` (`Surface.ROTATION_0`)
     *   - `270°` (rotated 90° CCW, top on left) -> `LANDSCAPE_90` (`Surface.ROTATION_90`)
     *   - `90°` (rotated 90° CW, top on right) -> `LANDSCAPE_NEG_90` (`Surface.ROTATION_270`)
     * - Landscape-natural devices (tablets, e.g. `1040x650`):
     *   - `0°` -> `LANDSCAPE_90` (`Surface.ROTATION_0`)
     *   - `180°` -> `LANDSCAPE_NEG_90` (`Surface.ROTATION_180`)
     *   - `90°` / `270°` -> `PORTRAIT_0` (follow OS auto-rotate without fighting `ROTATION_90`/`270`)
     */
    private fun classifyPhysicalBucket(
        degrees: Int,
        prev: PhysicalBucket,
        naturalLandscape: Boolean = false,
    ): PhysicalBucket {
        if (degrees == OrientationEventListener.ORIENTATION_UNKNOWN || degrees !in 0..359) {
            return PhysicalBucket.UNKNOWN
        }
        val distTo0 = minOf(degrees, 360 - degrees)
        val distTo90 = kotlin.math.abs(degrees - 90)
        val distTo180 = kotlin.math.abs(degrees - 180)
        val distTo270 = kotlin.math.abs(degrees - 270)

        if (naturalLandscape) {
            when (prev) {
                PhysicalBucket.LANDSCAPE_90 -> if (distTo0 <= 38) return PhysicalBucket.LANDSCAPE_90
                PhysicalBucket.LANDSCAPE_NEG_90 -> if (distTo180 <= 38) return PhysicalBucket.LANDSCAPE_NEG_90
                PhysicalBucket.PORTRAIT_0 -> if (distTo90 <= 38 || distTo270 <= 38) return PhysicalBucket.PORTRAIT_0
                PhysicalBucket.UNKNOWN -> Unit
            }
            return when {
                distTo0 <= 28 -> PhysicalBucket.LANDSCAPE_90
                distTo180 <= 28 -> PhysicalBucket.LANDSCAPE_NEG_90
                distTo90 <= 28 || distTo270 <= 28 -> PhysicalBucket.PORTRAIT_0
                else -> prev
            }
        }

        when (prev) {
            PhysicalBucket.PORTRAIT_0 -> if (distTo0 <= 38) return PhysicalBucket.PORTRAIT_0
            PhysicalBucket.LANDSCAPE_90 -> if (distTo270 <= 38) return PhysicalBucket.LANDSCAPE_90
            PhysicalBucket.LANDSCAPE_NEG_90 -> if (distTo90 <= 38) return PhysicalBucket.LANDSCAPE_NEG_90
            PhysicalBucket.UNKNOWN -> Unit
        }

        return when {
            distTo0 <= 28 -> PhysicalBucket.PORTRAIT_0
            distTo270 <= 28 -> PhysicalBucket.LANDSCAPE_90
            distTo90 <= 28 -> PhysicalBucket.LANDSCAPE_NEG_90
            else -> prev
        }
    }

    private fun expectedSurfaceRotation(
        bucket: PhysicalBucket,
        naturalLandscape: Boolean = false,
    ): Int? {
        if (naturalLandscape) {
            return when (bucket) {
                PhysicalBucket.LANDSCAPE_90 -> Surface.ROTATION_0
                PhysicalBucket.LANDSCAPE_NEG_90 -> Surface.ROTATION_180
                PhysicalBucket.PORTRAIT_0 -> null
                PhysicalBucket.UNKNOWN -> null
            }
        }
        return when (bucket) {
            PhysicalBucket.PORTRAIT_0 -> Surface.ROTATION_0
            PhysicalBucket.LANDSCAPE_90 -> Surface.ROTATION_90
            PhysicalBucket.LANDSCAPE_NEG_90 -> Surface.ROTATION_270
            PhysicalBucket.UNKNOWN -> null
        }
    }

    private fun requestedConstantForBucket(
        bucket: PhysicalBucket,
        naturalLandscape: Boolean = false,
    ): Int? {
        return when (bucket) {
            PhysicalBucket.PORTRAIT_0 -> if (naturalLandscape) {
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            } else {
                ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            }
            PhysicalBucket.LANDSCAPE_90 -> ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            PhysicalBucket.LANDSCAPE_NEG_90 -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
            PhysicalBucket.UNKNOWN -> null
        }
    }

    private fun cancelPendingSensorAssist() {
        pendingSensorAssistRunnable?.let { mainHandler.removeCallbacks(it) }
        pendingSensorAssistRunnable = null
    }

    private fun scheduleSensorAssistCheckOnUiThread(activity: Activity, targetBucket: PhysicalBucket) {
        cancelPendingSensorAssist()
        if (targetBucket == PhysicalBucket.UNKNOWN) return
        val gen = orientationGeneration
        val task = Runnable {
            pendingSensorAssistRunnable = null
            if (gen != orientationGeneration || activity.isFinishing || activity.isDestroyed) {
                return@Runnable
            }
            if (currentPhysicalBucket != targetBucket) {
                return@Runnable
            }
            val mode = desiredOrientationMode
            val autoOn = isSystemAutoRotateEnabled(activity)
            val allowAssist = when (mode) {
                OrientationControlMode.AUTO -> autoOn
                OrientationControlMode.LOCKED_LANDSCAPE,
                OrientationControlMode.TEMP_LANDSCAPE,
                -> targetBucket == PhysicalBucket.LANDSCAPE_90 || targetBucket == PhysicalBucket.LANDSCAPE_NEG_90
                OrientationControlMode.LOCKED_PORTRAIT,
                OrientationControlMode.TEMP_PORTRAIT,
                -> false
            }
            if (!allowAssist) return@Runnable
            val naturalLandscape = isNaturalLandscape(activity)
            lastIsNaturalLandscape = naturalLandscape
            val expectedRot = expectedSurfaceRotation(targetBucket, naturalLandscape) ?: return@Runnable
            val actualRot = getDisplayRotationCompat(activity)
            if (actualRot != expectedRot) {
                val explicitReq = requestedConstantForBucket(targetBucket, naturalLandscape) ?: return@Runnable
                runCatching {
                    if (activity.requestedOrientation != explicitReq) {
                        activity.requestedOrientation = explicitReq
                    }
                }
            }
        }
        pendingSensorAssistRunnable = task
        mainHandler.postDelayed(task, 260L)
    }

    private fun onPhysicalBucketUpdatedOnUiThread(activity: Activity, nextBucket: PhysicalBucket) {
        if (activity.isFinishing || activity.isDestroyed) return
        val autoRotateOn = isSystemAutoRotateEnabled(activity)
        when (desiredOrientationMode) {
            OrientationControlMode.TEMP_LANDSCAPE -> {
                if (autoRotateOn) {
                    val alignedLandscape =
                        nextBucket == PhysicalBucket.LANDSCAPE_90 ||
                            nextBucket == PhysicalBucket.LANDSCAPE_NEG_90
                    val pickedUpUprightFromFlat =
                        tempOverrideInitialBucket == PhysicalBucket.UNKNOWN &&
                            nextBucket == PhysicalBucket.PORTRAIT_0
                    if (alignedLandscape || pickedUpUprightFromFlat) {
                        desiredOrientationMode = OrientationControlMode.AUTO
                        tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                        runCatching {
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_USER) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                            }
                        }
                        scheduleSensorAssistCheckOnUiThread(activity, nextBucket)
                        return
                    }
                }
                if (nextBucket == PhysicalBucket.LANDSCAPE_90 || nextBucket == PhysicalBucket.LANDSCAPE_NEG_90) {
                    scheduleSensorAssistCheckOnUiThread(activity, nextBucket)
                }
            }
            OrientationControlMode.TEMP_PORTRAIT -> {
                if (autoRotateOn) {
                    val alignedPortrait = nextBucket == PhysicalBucket.PORTRAIT_0
                    val rotatedToNewLandscape =
                        nextBucket != PhysicalBucket.UNKNOWN &&
                            nextBucket != tempOverrideInitialBucket &&
                            (nextBucket == PhysicalBucket.LANDSCAPE_90 ||
                                nextBucket == PhysicalBucket.LANDSCAPE_NEG_90)
                    if (alignedPortrait || rotatedToNewLandscape) {
                        desiredOrientationMode = OrientationControlMode.AUTO
                        tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                        runCatching {
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_USER) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                            }
                        }
                        scheduleSensorAssistCheckOnUiThread(activity, nextBucket)
                    }
                }
            }
            OrientationControlMode.AUTO -> {
                if (autoRotateOn && nextBucket != PhysicalBucket.UNKNOWN) {
                    // Restore `SCREEN_ORIENTATION_USER` first so Android's native WindowManager animation
                    // drives the transition, with a 260ms deterministic fallback if an OEM ROM suppresses
                    // `+90°` (`ROTATION_90`) or `-90°` (`ROTATION_270`) auto-rotation.
                    val curReq = activity.requestedOrientation
                    if (curReq == ActivityInfo.SCREEN_ORIENTATION_PORTRAIT ||
                        curReq == ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE ||
                        curReq == ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
                    ) {
                        runCatching {
                            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                        }
                    }
                    scheduleSensorAssistCheckOnUiThread(activity, nextBucket)
                }
            }
            OrientationControlMode.LOCKED_LANDSCAPE -> {
                if (nextBucket == PhysicalBucket.LANDSCAPE_90 || nextBucket == PhysicalBucket.LANDSCAPE_NEG_90) {
                    val curReq = activity.requestedOrientation
                    if (curReq != ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE) {
                        runCatching {
                            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        }
                    }
                    scheduleSensorAssistCheckOnUiThread(activity, nextBucket)
                }
            }
            OrientationControlMode.LOCKED_PORTRAIT -> Unit
        }
    }

    private fun notifyWebViewOrientationChanged(webView: WebView, displayRotation: Int) {
        val deg = when (displayRotation) {
            Surface.ROTATION_90 -> 90
            Surface.ROTATION_180 -> 180
            Surface.ROTATION_270 -> -90
            else -> 0
        }
        webView.post {
            if (!webView.isAttachedToWindow) return@post
            val physAssign = buildPhysicalScreenJsAssign(readPhysicalDisplayMetrics(webView))
            webView.evaluateJavascript(
                "${physAssign}window.__KUKU_DISPLAY_ROTATION_DEG__=$deg;window.dispatchEvent(new Event('orientationchange'));",
                null,
            )
        }
    }

    private fun startOrientationMonitorsOnUiThread(activity: Activity) {
        attachedActivityRef = WeakReference(activity)
        lastObservedDisplayRotation = getDisplayRotationCompat(activity)
        lastIsNaturalLandscape = isNaturalLandscape(activity)
        val appCtx = activity.applicationContext

        if (orientationEventListener == null || orientationListenerContextRef?.get() !== appCtx) {
            runCatching { orientationEventListener?.disable() }
            orientationListenerContextRef = WeakReference(appCtx)
            orientationEventListener =
                object : OrientationEventListener(appCtx, SensorManager.SENSOR_DELAY_UI) {
                    override fun onOrientationChanged(orientation: Int) {
                        val next = classifyPhysicalBucket(
                            orientation,
                            currentPhysicalBucket,
                            lastIsNaturalLandscape,
                        )
                        if (next != currentPhysicalBucket) {
                            currentPhysicalBucket = next
                            val act = attachedActivityRef?.get() ?: return
                            if (next != PhysicalBucket.UNKNOWN) {
                                act.runOnUiThread {
                                    onPhysicalBucketUpdatedOnUiThread(act, next)
                                }
                            }
                        }
                    }
                }
        }
        runCatching {
            if (orientationEventListener?.canDetectOrientation() == true) {
                orientationEventListener?.enable()
            }
        }

        val dm = appCtx.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        if (dm != null && displayListener == null) {
            val listener = object : DisplayManager.DisplayListener {
                override fun onDisplayAdded(displayId: Int) = Unit
                override fun onDisplayRemoved(displayId: Int) = Unit
                override fun onDisplayChanged(displayId: Int) {
                    val act = attachedActivityRef?.get() ?: return
                    if (act.isFinishing || act.isDestroyed) return
                    val rot = getDisplayRotationCompat(act)
                    if (rot != lastObservedDisplayRotation) {
                        lastObservedDisplayRotation = rot
                        lastIsNaturalLandscape = isNaturalLandscape(act)
                        if (immersiveActive) {
                            applyImmersiveStateOnUiThread(act, true)
                        }
                        attachedWebView?.let { wv ->
                            refreshInsets(wv)
                            notifyWebViewOrientationChanged(wv, rot)
                            wv.postDelayed({
                                if (wv.isAttachedToWindow) {
                                    if (immersiveActive) {
                                        applyImmersiveStateOnUiThread(act, true)
                                    }
                                    refreshInsets(wv)
                                    notifyWebViewOrientationChanged(wv, rot)
                                }
                            }, 140L)
                        }
                    }
                }
            }
            displayListener = listener
            runCatching { dm.registerDisplayListener(listener, mainHandler) }
        }

        if (autoRotateSettingObserver == null) {
            val obs = object : ContentObserver(mainHandler) {
                override fun onChange(selfChange: Boolean) {
                    val act = attachedActivityRef?.get() ?: return
                    if (act.isFinishing || act.isDestroyed) return
                    val autoOn = isSystemAutoRotateEnabled(act)
                    if (autoOn) {
                        if (currentPhysicalBucket != PhysicalBucket.UNKNOWN) {
                            onPhysicalBucketUpdatedOnUiThread(act, currentPhysicalBucket)
                        } else if (desiredOrientationMode == OrientationControlMode.AUTO) {
                            runCatching {
                                act.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                            }
                        }
                    } else if (desiredOrientationMode == OrientationControlMode.AUTO) {
                        cancelPendingSensorAssist()
                        runCatching {
                            act.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                        }
                    }
                }
            }
            autoRotateSettingObserver = obs
            runCatching {
                appCtx.contentResolver.registerContentObserver(
                    Settings.System.getUriFor(Settings.System.ACCELEROMETER_ROTATION),
                    false,
                    obs,
                )
            }
        }
    }

    fun onActivityResume(activity: Activity) {
        activity.runOnUiThread {
            startOrientationMonitorsOnUiThread(activity)
            if (immersiveActive) {
                applyImmersiveStateOnUiThread(activity, true)
            }
        }
    }

    fun onActivityPause(activity: Activity) {
        val appCtx = activity.applicationContext
        activity.runOnUiThread {
            cancelPendingSensorAssist()
            runCatching { orientationEventListener?.disable() }
            displayListener?.let { listener ->
                val dm = appCtx.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
                runCatching { dm?.unregisterDisplayListener(listener) }
            }
            displayListener = null
            autoRotateSettingObserver?.let { obs ->
                runCatching { appCtx.contentResolver.unregisterContentObserver(obs) }
            }
            autoRotateSettingObserver = null
        }
    }

    internal class KukuAndroidUiJsBridge(
        private val webViewRef: WeakReference<WebView>,
    ) {
        @JavascriptInterface
        fun performHaptic(kind: String?) {
            val wv = webViewRef.get() ?: return
            wv.post {
                runCatching {
                    if (!wv.isAttachedToWindow) return@post
                    val constant = when (kind?.trim()?.lowercase()) {
                        "rigid", "heavy" -> HapticFeedbackConstants.LONG_PRESS
                        "medium" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                            HapticFeedbackConstants.CONTEXT_CLICK
                        } else {
                            HapticFeedbackConstants.KEYBOARD_TAP
                        }
                        else -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
                            HapticFeedbackConstants.CLOCK_TICK
                        } else {
                            HapticFeedbackConstants.KEYBOARD_TAP
                        }
                    }
                    if (!wv.isHapticFeedbackEnabled) {
                        wv.isHapticFeedbackEnabled = true
                    }
                    wv.performHapticFeedback(constant)
                }
            }
        }

        @JavascriptInterface
        fun setGestureExclusionRect(leftDp: Int, topDp: Int, widthDp: Int, heightDp: Int) {
            val wv = webViewRef.get() ?: return
            wv.post {
                runCatching {
                    updateGestureExclusionOnUiThread(wv, leftDp, topDp, widthDp, heightDp)
                }
            }
        }

        @JavascriptInterface
        fun clearGestureExclusionRect() {
            val wv = webViewRef.get() ?: return
            wv.post {
                runCatching {
                    clearGestureExclusionOnUiThread(wv)
                }
            }
        }

        @JavascriptInterface
        fun touchSlopPx(): Int = KukuHardwareInputBridge.touchSlopPx

        @JavascriptInterface
        fun controlLongPressMs(): Int = android.view.ViewConfiguration.getLongPressTimeout()

        @JavascriptInterface
        fun setRemoteStageCaptureActive(active: Boolean) {
            KukuHardwareInputBridge.setStageCaptureRequested(active)
        }

        @JavascriptInterface
        fun getPhysicalDisplaySize(): String {
            val wv = webViewRef.get()
                ?: return "{\"width\":0,\"height\":0,\"webViewWidth\":0,\"webViewHeight\":0,\"density\":1.0}"
            val m = runCatching { readPhysicalDisplayMetrics(wv) }.getOrElse {
                PhysicalDisplayMetrics(0, 0, 0, 0, 1f)
            }
            return "{\"width\":${m.width},\"height\":${m.height},\"webViewWidth\":${m.webViewWidth},\"webViewHeight\":${m.webViewHeight},\"density\":${m.density}}"
        }

        private var speechRecognizer: SpeechRecognizer? = null

        private fun dispatchSpeechEvent(wv: WebView, text: String, isFinal: Boolean, error: String?) {
            val escapedText = org.json.JSONObject.quote(text)
            val errJson = if (error != null) org.json.JSONObject.quote(error) else "null"
            val js = "window.dispatchEvent(new CustomEvent('kuku-speech-result',{detail:{text:$escapedText,isFinal:$isFinal,error:$errJson}}));"
            wv.post { runCatching { wv.evaluateJavascript(js, null) } }
        }

        @JavascriptInterface
        fun showSoftKeyboard(): Boolean {
            val wv = webViewRef.get() ?: return false
            wv.post {
                runCatching {
                    val act = attachedActivityRef?.get()
                    wv.requestFocus()
                    if (act != null) {
                        WindowCompat.getInsetsController(act.window, wv)
                            .show(WindowInsetsCompat.Type.ime())
                    }
                    val imm = wv.context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
                    imm?.showSoftInput(wv, InputMethodManager.SHOW_IMPLICIT)
                }
            }
            return true
        }

        @JavascriptInterface
        fun hideSoftKeyboard(): Boolean {
            val wv = webViewRef.get() ?: return false
            wv.post {
                runCatching {
                    val act = attachedActivityRef?.get()
                    if (act != null) {
                        WindowCompat.getInsetsController(act.window, wv)
                            .hide(WindowInsetsCompat.Type.ime())
                    }
                    val imm = wv.context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
                    imm?.hideSoftInputFromWindow(wv.windowToken, 0)
                }
            }
            return true
        }

        @JavascriptInterface
        fun isSpeechRecognitionAvailable(): Boolean {
            val wv = webViewRef.get() ?: return false
            return runCatching {
                SpeechRecognizer.isRecognitionAvailable(wv.context)
            }.getOrDefault(false)
        }

        @JavascriptInterface
        fun startSpeechRecognition(locale: String?, partialResults: Boolean): Boolean {
            val wv = webViewRef.get() ?: return false
            val ctx = wv.context
            if (!runCatching { SpeechRecognizer.isRecognitionAvailable(ctx) }.getOrDefault(false)) {
                dispatchSpeechEvent(wv, "", true, "unavailable")
                return false
            }
            val granted = ContextCompat.checkSelfPermission(
                ctx,
                Manifest.permission.RECORD_AUDIO,
            ) == PackageManager.PERMISSION_GRANTED
            if (!granted) {
                dispatchSpeechEvent(wv, "", true, "permission_denied")
                return false
            }
            wv.post {
                runCatching {
                    speechRecognizer?.destroy()
                    val rec = SpeechRecognizer.createSpeechRecognizer(ctx)
                    speechRecognizer = rec
                    rec.setRecognitionListener(object : RecognitionListener {
                        override fun onReadyForSpeech(params: Bundle?) {}
                        override fun onBeginningOfSpeech() {}
                        override fun onRmsChanged(rmsdB: Float) {}
                        override fun onBufferReceived(buffer: ByteArray?) {}
                        override fun onEndOfSpeech() {}
                        override fun onEvent(eventType: Int, params: Bundle?) {}
                        override fun onError(error: Int) {
                            dispatchSpeechEvent(wv, "", true, "error_$error")
                        }
                        override fun onResults(results: Bundle?) {
                            val list = results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                            dispatchSpeechEvent(wv, list?.firstOrNull().orEmpty(), true, null)
                        }
                        override fun onPartialResults(partialResultsBundle: Bundle?) {
                            val list = partialResultsBundle?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)
                            val txt = list?.firstOrNull().orEmpty()
                            if (txt.isNotEmpty()) {
                                dispatchSpeechEvent(wv, txt, false, null)
                            }
                        }
                    })
                    val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
                        putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
                        putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, partialResults)
                        if (!locale.isNullOrBlank()) {
                            putExtra(RecognizerIntent.EXTRA_LANGUAGE, locale.trim())
                        }
                    }
                    rec.startListening(intent)
                }.onFailure {
                    dispatchSpeechEvent(wv, "", true, "start_failed")
                }
            }
            return true
        }

        @JavascriptInterface
        fun stopSpeechRecognition() {
            val wv = webViewRef.get() ?: return
            wv.post {
                runCatching {
                    speechRecognizer?.stopListening()
                    speechRecognizer?.destroy()
                    speechRecognizer = null
                }
            }
        }
    }

    private fun updateGestureExclusionOnUiThread(
        wv: WebView,
        leftDp: Int,
        topDp: Int,
        widthDp: Int,
        heightDp: Int,
    ) {
        if (widthDp <= 0 || heightDp <= 0) {
            latestExclusionRectDp = null
            applyStoredGestureExclusionOnUiThread(wv, null)
            return
        }
        val spec = ExclusionRectDp(
            leftDp = leftDp,
            topDp = topDp,
            widthDp = widthDp,
            heightDp = heightDp,
        )
        latestExclusionRectDp = spec
        applyStoredGestureExclusionOnUiThread(wv, spec)
    }

    private fun clearGestureExclusionOnUiThread(wv: WebView) {
        latestExclusionRectDp = null
        applyStoredGestureExclusionOnUiThread(wv, null)
    }

    private fun updateSystemGestureInsets(insets: WindowInsetsCompat) {
        val sysGestures = insets.getInsets(
            WindowInsetsCompat.Type.systemGestures() or
                WindowInsetsCompat.Type.mandatorySystemGestures(),
        )
        lastSystemGestureLeftPx = sysGestures.left.coerceAtLeast(0)
        lastSystemGestureRightPx = sysGestures.right.coerceAtLeast(0)
    }

    private fun applyStoredGestureExclusionOnUiThread(wv: WebView, spec: ExclusionRectDp?) {
        val viewW = wv.width
        val viewH = wv.height
        if (viewW <= 0 || viewH <= 0) {
            return
        }
        val density = wv.resources.displayMetrics.density.coerceAtLeast(1f)
        val rects = computeEffectiveGestureExclusionRects(
            viewW = viewW,
            viewH = viewH,
            density = density,
            immersiveActive = immersiveActive,
            sysGestureLeftPx = lastSystemGestureLeftPx,
            sysGestureRightPx = lastSystemGestureRightPx,
            jsExclusionRectDp = spec,
        )
        ViewCompat.setSystemGestureExclusionRects(wv, rects)
    }

    private fun pushInsetsToJs(webView: WebView, density: Float, insets: WindowInsetsCompat) {
        webView.post {
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
            )
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            val topDp = (bars.top / density).roundToInt().coerceAtLeast(0)
            val bottomDp = (bars.bottom / density).roundToInt().coerceAtLeast(0)
            val leftDp = (bars.left / density).roundToInt().coerceAtLeast(0)
            val rightDp = (bars.right / density).roundToInt().coerceAtLeast(0)
            val imeRawDp = (ime.bottom / density).roundToInt().coerceAtLeast(0)
            val winHeightDp = (webView.height / density).roundToInt().coerceAtLeast(0)

            val rootHeightPx = webView.rootView?.height ?: 0
            val rootHeightDp = (rootHeightPx / density).roundToInt().coerceAtLeast(0)
            val loc = IntArray(2)
            if (webView.isAttachedToWindow) {
                webView.getLocationOnScreen(loc)
            }
            val webViewTopDp = (loc[1] / density).roundToInt().coerceAtLeast(0)
            val imeOverlapDp = if (ime.bottom > 0 && rootHeightPx > 0 && webView.height > 0) {
                val webViewBottomPx = loc[1] + webView.height
                val imeTopPx = rootHeightPx - ime.bottom
                val overlapPx = (webViewBottomPx - imeTopPx).coerceAtLeast(0).coerceAtMost(ime.bottom)
                (overlapPx / density).roundToInt().coerceAtLeast(0)
            } else {
                0
            }

            val phys = readPhysicalDisplayMetrics(webView)

            val js = buildString {
                append(buildPhysicalScreenJsAssign(phys))
                append("window.__KUKU_SAFE_INSETS__={top:")
                append(topDp)
                append(",bottom:")
                append(bottomDp)
                append(",left:")
                append(leftDp)
                append(",right:")
                append(rightDp)
                append("};")
                append("window.__KUKU_ROOT_HEIGHT__=").append(rootHeightDp).append(";")
                append("window.__KUKU_WEBVIEW_TOP__=").append(webViewTopDp).append(";")
                append("window.__KUKU_WIN_HEIGHT__=").append(winHeightDp).append(";")
                append("window.__KUKU_IME_RAW__=").append(imeRawDp).append(";")
                append("window.__KUKU_IME_OVERLAP__=").append(imeOverlapDp).append(";")
                append("window.__KUKU_IME_BOTTOM__=").append(imeOverlapDp).append(";")
                append("if(document&&document.documentElement){")
                append("var s=document.documentElement.style;")
                append("s.setProperty('--kuku-safe-top','").append(topDp).append("px');")
                append("s.setProperty('--kuku-safe-bottom','").append(bottomDp).append("px');")
                append("s.setProperty('--kuku-safe-left','").append(leftDp).append("px');")
                append("s.setProperty('--kuku-safe-right','").append(rightDp).append("px');")
                append("s.setProperty('--kuku-ime-bottom','").append(imeOverlapDp).append("px');")
                append("}")
                append("window.dispatchEvent(new CustomEvent('kuku-ime-inset',{detail:{raw:")
                append(imeRawDp)
                append(",overlap:")
                append(imeOverlapDp)
                append(",rootHeight:")
                append(rootHeightDp)
                append(",webViewTop:")
                append(webViewTopDp)
                append("}}));")
            }
            webView.evaluateJavascript(js, null)
        }
    }

    fun attach(activity: Activity, webView: WebView) {
        attachedWebViewRef = WeakReference(webView)
        activity.runOnUiThread {
            val isNewWebView = jsBridgeWebViewRef?.get() !== webView
            if (isNewWebView) {
                jsBridgeWebViewRef = WeakReference(webView)
                latestExclusionRectDp = null
                runCatching {
                    webView.addJavascriptInterface(
                        KukuAndroidUiJsBridge(WeakReference(webView)),
                        JS_INTERFACE_NAME,
                    )
                }
            }
            runCatching {
                val window = activity.window
                WindowCompat.setDecorFitsSystemWindows(window, false)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    val lp = window.attributes
                    val cutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                    if (lp.layoutInDisplayCutoutMode != cutoutMode) {
                        lp.layoutInDisplayCutoutMode = cutoutMode
                        window.attributes = lp
                    }
                } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    val lp = window.attributes
                    if (lp.layoutInDisplayCutoutMode != WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES) {
                        lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                        window.attributes = lp
                    }
                }
                @Suppress("DEPRECATION")
                window.statusBarColor = Color.TRANSPARENT
                @Suppress("DEPRECATION")
                window.navigationBarColor = Color.TRANSPARENT
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    window.isNavigationBarContrastEnforced = false
                }
                WindowCompat.getInsetsController(window, webView).apply {
                    isAppearanceLightStatusBars = lightSystemBars
                    isAppearanceLightNavigationBars = lightSystemBars
                }
            }
            ViewCompat.setOnApplyWindowInsetsListener(webView) { v, insets ->
                updateSystemGestureInsets(insets)
                val density = v.resources.displayMetrics.density.coerceAtLeast(1f)
                pushInsetsToJs(webView, density, insets)
                runCatching {
                    applyStoredGestureExclusionOnUiThread(webView, latestExclusionRectDp)
                }
                insets
            }
            if (isNewWebView) {
                webView.addOnLayoutChangeListener { v, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom ->
                    if (left != oldLeft ||
                        top != oldTop ||
                        right - left != oldRight - oldLeft ||
                        bottom - top != oldBottom - oldTop
                    ) {
                        val curInsets = ViewCompat.getRootWindowInsets(v)
                        if (curInsets != null) {
                            val density = v.resources.displayMetrics.density.coerceAtLeast(1f)
                            pushInsetsToJs(webView, density, curInsets)
                        } else {
                            pushPhysicalScreenToJs(webView)
                        }
                        runCatching {
                            applyStoredGestureExclusionOnUiThread(webView, latestExclusionRectDp)
                        }
                    }
                }
            }
            runCatching {
                applyStoredGestureExclusionOnUiThread(webView, latestExclusionRectDp)
            }
            ViewCompat.setWindowInsetsAnimationCallback(
                webView,
                object : WindowInsetsAnimationCompat.Callback(DISPATCH_MODE_CONTINUE_ON_SUBTREE) {
                    override fun onProgress(
                        insets: WindowInsetsCompat,
                        runningAnimations: MutableList<WindowInsetsAnimationCompat>,
                    ): WindowInsetsCompat {
                        val density = webView.resources.displayMetrics.density.coerceAtLeast(1f)
                        pushInsetsToJs(webView, density, insets)
                        return insets
                    }
                },
            )
            if (immersiveActive) {
                applyImmersiveStateOnUiThread(activity, true)
            }
            startOrientationMonitorsOnUiThread(activity)
            ViewCompat.requestApplyInsets(webView)
            pushPhysicalScreenToJs(webView)
        }
    }

    fun refreshInsets(webView: WebView) {
        webView.post {
            if (!webView.isAttachedToWindow) return@post
            ViewCompat.requestApplyInsets(webView)
            val cur = ViewCompat.getRootWindowInsets(webView)
            if (cur != null) {
                updateSystemGestureInsets(cur)
                val density = webView.resources.displayMetrics.density.coerceAtLeast(1f)
                pushInsetsToJs(webView, density, cur)
                runCatching {
                    applyStoredGestureExclusionOnUiThread(webView, latestExclusionRectDp)
                }
            } else {
                val phys = readPhysicalDisplayMetrics(webView)
                webView.evaluateJavascript(buildPhysicalScreenJsAssign(phys), null)
            }
        }
    }

    fun setSystemBarTheme(activity: Activity, light: Boolean) {
        lightSystemBars = light
        activity.runOnUiThread {
            runCatching {
                val anchor = attachedWebView ?: activity.window.decorView
                WindowCompat.getInsetsController(activity.window, anchor).apply {
                    isAppearanceLightStatusBars = light
                    isAppearanceLightNavigationBars = light
                }
            }
        }
    }

    fun setScreenOrientation(activity: Activity, orientation: String): String {
        val normalized = when (orientation.trim().lowercase()) {
            "auto_landscape" -> "auto_landscape"
            "manual_landscape" -> "manual_landscape"
            "manual_portrait" -> "manual_portrait"
            "landscape" -> "landscape"
            "portrait" -> "portrait"
            else -> "auto"
        }
        activity.runOnUiThread {
            runCatching {
                startOrientationMonitorsOnUiThread(activity)
                cancelPendingSensorAssist()
                val gen = ++orientationGeneration
                val cfg = activity.resources.configuration
                val isPhone = cfg.smallestScreenWidthDp < 600
                val autoRotateOn = isSystemAutoRotateEnabled(activity)
                val bucket = currentPhysicalBucket
                val displayRot = getDisplayRotationCompat(activity)
                val naturalLandscape = isNaturalLandscape(activity)
                lastIsNaturalLandscape = naturalLandscape
                val currentlyLandscape =
                    cfg.orientation == Configuration.ORIENTATION_LANDSCAPE ||
                        (if (naturalLandscape) {
                            displayRot == Surface.ROTATION_0 || displayRot == Surface.ROTATION_180
                        } else {
                            displayRot == Surface.ROTATION_90 || displayRot == Surface.ROTATION_270
                        }) ||
                        activity.requestedOrientation == ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE ||
                        activity.requestedOrientation == ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE ||
                        activity.requestedOrientation == ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE

                when (normalized) {
                    "auto" -> {
                        desiredOrientationMode = OrientationControlMode.AUTO
                        tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                        val physicallySideways =
                            bucket == PhysicalBucket.LANDSCAPE_90 ||
                                bucket == PhysicalBucket.LANDSCAPE_NEG_90
                        if (isPhone && currentlyLandscape && !physicallySideways) {
                            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT
                            activity.window.decorView.postDelayed({
                                runCatching {
                                    if (!activity.isFinishing &&
                                        !activity.isDestroyed &&
                                        gen == orientationGeneration &&
                                        desiredOrientationMode == OrientationControlMode.AUTO
                                    ) {
                                        activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                                        if (isSystemAutoRotateEnabled(activity)) {
                                            scheduleSensorAssistCheckOnUiThread(activity, currentPhysicalBucket)
                                        }
                                        attachedWebView?.let { wv ->
                                            if (wv.isAttachedToWindow) {
                                                if (immersiveActive) {
                                                    applyImmersiveStateOnUiThread(activity, true)
                                                }
                                                refreshInsets(wv)
                                            }
                                        }
                                    }
                                }
                            }, 220L)
                        } else {
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_USER) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                            }
                            if (autoRotateOn && bucket != PhysicalBucket.UNKNOWN) {
                                scheduleSensorAssistCheckOnUiThread(activity, bucket)
                            }
                        }
                    }
                    "auto_landscape", "manual_landscape" -> {
                        val physicallySideways =
                            bucket == PhysicalBucket.LANDSCAPE_90 ||
                                bucket == PhysicalBucket.LANDSCAPE_NEG_90
                        if (autoRotateOn && physicallySideways) {
                            desiredOrientationMode = OrientationControlMode.AUTO
                            tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_USER) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                            }
                            scheduleSensorAssistCheckOnUiThread(activity, bucket)
                        } else {
                            desiredOrientationMode = OrientationControlMode.TEMP_LANDSCAPE
                            tempOverrideInitialBucket = bucket
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                            }
                            if (physicallySideways) {
                                scheduleSensorAssistCheckOnUiThread(activity, bucket)
                            }
                        }
                    }
                    "manual_portrait" -> {
                        val physicallySideways =
                            bucket == PhysicalBucket.LANDSCAPE_90 ||
                                bucket == PhysicalBucket.LANDSCAPE_NEG_90
                        if (autoRotateOn && !physicallySideways) {
                            desiredOrientationMode = OrientationControlMode.AUTO
                            tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT
                            activity.window.decorView.postDelayed({
                                runCatching {
                                    if (!activity.isFinishing &&
                                        !activity.isDestroyed &&
                                        gen == orientationGeneration &&
                                        desiredOrientationMode == OrientationControlMode.AUTO
                                    ) {
                                        activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_USER
                                        if (isSystemAutoRotateEnabled(activity)) {
                                            scheduleSensorAssistCheckOnUiThread(activity, currentPhysicalBucket)
                                        }
                                        attachedWebView?.let { wv ->
                                            if (wv.isAttachedToWindow) {
                                                if (immersiveActive) {
                                                    applyImmersiveStateOnUiThread(activity, true)
                                                }
                                                refreshInsets(wv)
                                            }
                                        }
                                    }
                                }
                            }, 220L)
                        } else if (autoRotateOn) {
                            desiredOrientationMode = OrientationControlMode.TEMP_PORTRAIT
                            tempOverrideInitialBucket = bucket
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                            }
                        } else {
                            desiredOrientationMode = OrientationControlMode.LOCKED_PORTRAIT
                            tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                            if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT) {
                                activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                            }
                        }
                    }
                    "landscape" -> {
                        desiredOrientationMode = OrientationControlMode.LOCKED_LANDSCAPE
                        tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                        if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE) {
                            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
                        }
                        if (bucket == PhysicalBucket.LANDSCAPE_90 || bucket == PhysicalBucket.LANDSCAPE_NEG_90) {
                            scheduleSensorAssistCheckOnUiThread(activity, bucket)
                        }
                    }
                    "portrait" -> {
                        desiredOrientationMode = OrientationControlMode.LOCKED_PORTRAIT
                        tempOverrideInitialBucket = PhysicalBucket.UNKNOWN
                        if (activity.requestedOrientation != ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT) {
                            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
                        }
                    }
                }

                if (immersiveActive) {
                    applyImmersiveStateOnUiThread(activity, true)
                }
                attachedWebView?.let { wv ->
                    refreshInsets(wv)
                    wv.postDelayed({
                        if (wv.isAttachedToWindow) {
                            if (immersiveActive) {
                                applyImmersiveStateOnUiThread(activity, true)
                            }
                            refreshInsets(wv)
                        }
                    }, 180L)
                }
            }
        }
        return normalized
    }

    fun setImmersiveSystemBars(activity: Activity, immersive: Boolean) {
        immersiveActive = immersive
        activity.runOnUiThread {
            applyImmersiveStateOnUiThread(activity, immersive)
            attachedWebView?.let { wv ->
                runCatching {
                    applyStoredGestureExclusionOnUiThread(wv, latestExclusionRectDp)
                }
                refreshInsets(wv)
                wv.postDelayed({
                    if (wv.isAttachedToWindow) {
                        runCatching {
                            applyStoredGestureExclusionOnUiThread(wv, latestExclusionRectDp)
                        }
                        refreshInsets(wv)
                    }
                }, 180L)
            }
        }
    }

    fun reapplyImmersiveIfNeeded(activity: Activity) {
        if (!immersiveActive) return
        activity.runOnUiThread {
            applyImmersiveStateOnUiThread(activity, true)
        }
    }

    private fun applyImmersiveStateOnUiThread(activity: Activity, immersive: Boolean) {
        runCatching {
            val window = activity.window
            WindowCompat.setDecorFitsSystemWindows(window, false)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val lp = window.attributes
                val cutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
                if (lp.layoutInDisplayCutoutMode != cutoutMode) {
                    lp.layoutInDisplayCutoutMode = cutoutMode
                    window.attributes = lp
                }
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                val lp = window.attributes
                val cutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                if (lp.layoutInDisplayCutoutMode != cutoutMode) {
                    lp.layoutInDisplayCutoutMode = cutoutMode
                    window.attributes = lp
                }
            }
            val anchor = attachedWebView ?: window.decorView
            WindowCompat.getInsetsController(window, anchor).apply {
                systemBarsBehavior =
                    WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                isAppearanceLightStatusBars = lightSystemBars
                isAppearanceLightNavigationBars = lightSystemBars
                if (immersive) {
                    hide(WindowInsetsCompat.Type.systemBars())
                } else {
                    show(WindowInsetsCompat.Type.systemBars())
                }
            }
            attachedWebView?.let { wv ->
                runCatching {
                    applyStoredGestureExclusionOnUiThread(wv, latestExclusionRectDp)
                }
                ViewCompat.requestApplyInsets(wv)
            }
        }
    }
}
