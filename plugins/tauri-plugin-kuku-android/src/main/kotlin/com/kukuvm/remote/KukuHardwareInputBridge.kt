package com.kukuvm.remote

import android.app.UiModeManager
import android.content.Context
import android.content.res.Configuration
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyCharacterMap
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.webkit.WebView
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * Shared zero-permission external keyboard & trackpad bridge for Android tablets and phones
 * (e.g. Vivo Pad5 Pro + Magic Keyboard, Xiaomi/OPPO/Samsung/Lenovo pogo-pin & Bluetooth docks)
 * across all 3 flavors (`controller`, `agent`, `full`).
 *
 * Solves two Android OS / WebView input quirks when controlling Windows, macOS, or Linux hosts:
 * 1. **Physical Keyboard Shortcuts (`Win+D`, `Alt+Tab`, `Win`, `Esc`)**:
 *    - When `KukuAccessibilityService` is enabled (`full`/`agent`) and the user is actively
 *      focused on a remote desktop stage (`isRemoteDesktopStageFocused() == true`),
 *      [onAccessibilityKeyEvent] intercepts hardware keyboard chords *before* Android
 *      `PhoneWindowManager` steals `Win+D` (Home) or `Alt+Tab` (Recents).
 *    - On all flavors (including Store `controller`), [onActivityKeyEvent] intercepts physical
 *      hardware keys in `MainActivity.dispatchKeyEvent` *before* Android Chinese IMEs blank out
 *      `KeyboardEvent.code` (`""` / `keyCode = 229`) or convert `ESC` into Android Back.
 * 2. **External Trackpad Tap-to-Click & Right-Click (`TOOL_TYPE_FINGER` on `SOURCE_MOUSE`/`SOURCE_TOUCHPAD`)**:
 *    - Android `TouchpadInputMapper` / OEM cursor engines deliver hover moves as `SOURCE_MOUSE`
 *      (`pointerType === "mouse"`), while tap-to-click / clickpad presses often enter
 *      `WebView.onTouchEvent` with `TOOL_TYPE_FINGER` (`pointerType === "touch"`).
 *    - [observePointerMotion] marks external mouse/touchpad down/move/up events on
 *      `window.__kukuExternalTrackpadTouchActive` and converts `BUTTON_SECONDARY` right-clicks
 *      instead of letting Android interpret right-click as global Back navigation.
 */
object KukuHardwareInputBridge {
    private const val RIGHT_CLICK_DEDUP_WINDOW_MS = 80L

    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile
    private var webViewRef: WeakReference<WebView>? = null

    @Volatile
    var isAndroidTv: Boolean = false
        private set

    @Volatile
    private var lastTvFlagWebViewRef: WeakReference<WebView>? = null
    private val lastTvFlagState = AtomicInteger(-1)
    @Volatile
    private var lastTrackpadFlagWebViewRef: WeakReference<WebView>? = null
    private val lastTrackpadFlagState = AtomicInteger(-1)

    private val activityResumedAndFocused = AtomicBoolean(false)
    private val stageCaptureRequested = AtomicBoolean(false)
    @Volatile
    var touchSlopPx = 0
        private set
    private val lastA11yKeyCode = AtomicInteger(0)
    private val lastA11yAction = AtomicInteger(-1)
    private val lastA11yHandledAtMs = AtomicLong(0L)
    private val lastMappedButtons = AtomicInteger(0)
    private val lastMotionRightDownAtMs = AtomicLong(-1L)
    private val lastMotionRightUpAtMs = AtomicLong(-1L)
    private val nativeRightBtnKeyDownSent = AtomicBoolean(false)

    // Native physical gamepad state (Xbox / DualSense / Switch / 8BitDo over Bluetooth or USB-OTG).
    private val gamepadLock = Any()
    private var gamepadDigitalMask: Int = 0
    private var gamepadDpadKeyMask: Int = 0
    private var gamepadHatMask: Int = 0
    private var gamepadLx: Int = 0
    private var gamepadLy: Int = 0
    private var gamepadRx: Int = 0
    private var gamepadRy: Int = 0
    private var gamepadLt: Int = 0
    private var gamepadRt: Int = 0
    private var lastGamepadDeviceName: String = ""
    private var lastGamepadSig: String = ""
    private var lastGamepadEmitMs: Long = 0L

    fun attachWebView(webView: WebView) {
        webViewRef = WeakReference(webView)
        touchSlopPx = ViewConfiguration.get(webView.context).scaledTouchSlop
        syncAndroidTvFlag(webView, force = true)
        syncConnectedGamepadDevice(webView)
        webView.setOnGenericMotionListener { _, event -> dispatchMouseWheel(webView, event) }
    }

    // A WebView may consume ACTION_SCROLL without delivering a DOM wheel event.
    // Intercept at the view so x/y are local even with window insets or split screen.
    private fun dispatchMouseWheel(view: WebView, event: MotionEvent): Boolean {
        if (event.actionMasked != MotionEvent.ACTION_SCROLL ||
            !event.isFromSource(InputDevice.SOURCE_MOUSE) ||
            !isRemoteDesktopStageFocused() || !view.isAttachedToWindow ||
            view.width <= 0 || view.height <= 0
        ) return false

        val horizontal = event.getAxisValue(MotionEvent.AXIS_HSCROLL)
        val vertical = event.getAxisValue(MotionEvent.AXIS_VSCROLL)
        if (horizontal == 0f && vertical == 0f) return false
        val x = event.x / view.width
        val y = event.y / view.height
        if (!x.isFinite() || !y.isFinite() || !horizontal.isFinite() || !vertical.isFinite()) return false

        // Defer WebView's default path until the page has hit-tested the pointer.
        // Calling onGenericMotionEvent directly avoids re-entering this listener.
        val copy = MotionEvent.obtain(event)
        val js = "typeof window.__kukuOnNativeMouseWheel==='function'&&" +
            "window.__kukuOnNativeMouseWheel($x,$y,$horizontal,$vertical);"
        try {
            view.evaluateJavascript(js) { handled ->
                try {
                    if (handled != "true" && view.isAttachedToWindow && view.hasWindowFocus()) {
                        view.onGenericMotionEvent(copy)
                    }
                } finally {
                    copy.recycle()
                }
            }
        } catch (_: Throwable) {
            copy.recycle()
            return false
        }
        return true
    }

    fun setActivityFocused(focused: Boolean) {
        activityResumedAndFocused.set(focused)
        if (!focused) {
            lastMappedButtons.set(0)
            if (nativeRightBtnKeyDownSent.getAndSet(false)) {
                dispatchNativeMouseButtonToJs(button = 2, pressed = false)
            }
            pushTrackpadFlagToJs(false, 0)
            resetNativeGamepadStateAndEmit()
        } else {
            webViewRef?.get()?.let { wv ->
                syncAndroidTvFlag(wv, force = true)
                syncConnectedGamepadDevice(wv)
            }
        }
    }

    fun setStageCaptureRequested(active: Boolean) {
        stageCaptureRequested.set(active)
    }

    fun isRemoteDesktopStageFocused(): Boolean =
        activityResumedAndFocused.get() && stageCaptureRequested.get()

    private fun detectAndroidTv(context: Context): Boolean {
        val uiModeManager = context.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        return uiModeManager?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
    }

    private fun syncAndroidTvFlag(webView: WebView, force: Boolean = false) {
        val tv = detectAndroidTv(webView.context)
        isAndroidTv = tv
        val stateInt = if (tv) 1 else 0
        val sameWebView = lastTvFlagWebViewRef?.get() === webView
        if (!force && sameWebView && lastTvFlagState.get() == stateInt) {
            return
        }
        val js = "window.__kukuIsAndroidTv=${if (tv) "true" else "false"};"
        mainHandler.post {
            if (webView.isAttachedToWindow) {
                lastTvFlagWebViewRef = WeakReference(webView)
                lastTvFlagState.set(stateInt)
                runCatching { webView.evaluateJavascript(js, null) }
            }
        }
    }

    private fun normalizeButtonState(rawButtons: Int): Int {
        if (!isAndroidTv) return rawButtons
        return if ((rawButtons and MotionEvent.BUTTON_BACK) != 0) {
            (rawButtons and MotionEvent.BUTTON_BACK.inv()) or MotionEvent.BUTTON_SECONDARY
        } else {
            rawButtons
        }
    }

    private fun evaluateJsAsync(webView: WebView, js: String) {
        mainHandler.post {
            if (webView.isAttachedToWindow) {
                runCatching { webView.evaluateJavascript(js, null) }
            }
        }
    }

    private fun isGamepadDevice(device: InputDevice?): Boolean {
        if (device == null || device.isVirtual) return false
        val src = device.sources
        return (src and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
            (src and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
    }

    private fun findFirstConnectedGamepadName(): String? {
        for (id in InputDevice.getDeviceIds()) {
            val dev = runCatching { InputDevice.getDevice(id) }.getOrNull() ?: continue
            if (isGamepadDevice(dev)) {
                return dev.name?.takeIf { it.isNotBlank() } ?: "Gamepad"
            }
        }
        return null
    }

    private fun escapeJsSingleQuoted(raw: String): String =
        raw.replace("\\", "\\\\")
            .replace("'", "\\'")
            .replace("\n", " ")
            .replace("\r", " ")

    private fun syncConnectedGamepadDevice(webView: WebView) {
        val name = findFirstConnectedGamepadName()
        val connected = name != null
        val safeName = escapeJsSingleQuoted(name ?: "")
        synchronized(gamepadLock) {
            lastGamepadDeviceName = name ?: ""
        }
        val js =
            "typeof window.__kukuOnNativeGamepadDevice==='function'&&" +
                "window.__kukuOnNativeGamepadDevice($connected,'$safeName');"
        evaluateJsAsync(webView, js)
    }

    private fun mapAndroidGamepadKeyBit(keyCode: Int, fromGamepadDevice: Boolean): Int = when (keyCode) {
        KeyEvent.KEYCODE_BUTTON_A -> 1 shl 0
        KeyEvent.KEYCODE_BUTTON_B -> 1 shl 1
        KeyEvent.KEYCODE_BUTTON_X -> 1 shl 2
        KeyEvent.KEYCODE_BUTTON_Y -> 1 shl 3
        KeyEvent.KEYCODE_BUTTON_L1 -> 1 shl 4
        KeyEvent.KEYCODE_BUTTON_R1 -> 1 shl 5
        KeyEvent.KEYCODE_BUTTON_L2 -> 1 shl 6
        KeyEvent.KEYCODE_BUTTON_R2 -> 1 shl 7
        KeyEvent.KEYCODE_BUTTON_SELECT -> 1 shl 8
        KeyEvent.KEYCODE_BACK -> if (fromGamepadDevice) (1 shl 8) else 0
        KeyEvent.KEYCODE_BUTTON_START -> 1 shl 9
        KeyEvent.KEYCODE_BUTTON_THUMBL -> 1 shl 10
        KeyEvent.KEYCODE_BUTTON_THUMBR -> 1 shl 11
        KeyEvent.KEYCODE_DPAD_UP -> if (fromGamepadDevice) (1 shl 12) else 0
        KeyEvent.KEYCODE_DPAD_DOWN -> if (fromGamepadDevice) (1 shl 13) else 0
        KeyEvent.KEYCODE_DPAD_LEFT -> if (fromGamepadDevice) (1 shl 14) else 0
        KeyEvent.KEYCODE_DPAD_RIGHT -> if (fromGamepadDevice) (1 shl 15) else 0
        KeyEvent.KEYCODE_BUTTON_MODE -> 1 shl 16
        else -> 0
    }

    private fun quantizeAndroidAxis(event: MotionEvent, device: InputDevice?, axis: Int): Int {
        val raw = event.getAxisValue(axis)
        if (!raw.isFinite()) return 0
        val flat = device?.getMotionRange(axis, event.source)?.flat ?: 0f
        val dz = maxOf(0.08f, flat)
        if (kotlin.math.abs(raw) < dz) return 0
        val clamped = raw.coerceIn(-1f, 1f)
        return kotlin.math.round(clamped * 32767f).toInt().coerceIn(-32767, 32767)
    }

    private fun quantizeAndroidTrigger(value: Float): Int {
        if (!value.isFinite() || value < 0.03f) return 0
        return kotlin.math.round(value.coerceIn(0f, 1f) * 65535f).toInt().coerceIn(0, 65535)
    }

    private fun emitGamepadStateToJsLocked(force: Boolean) {
        val wv = webViewRef?.get() ?: return
        var buttons = gamepadDigitalMask or gamepadDpadKeyMask or gamepadHatMask
        if (gamepadLt >= 10000) buttons = buttons or (1 shl 6)
        if (gamepadRt >= 10000) buttons = buttons or (1 shl 7)
        val sig = "$buttons:$gamepadLx:$gamepadLy:$gamepadRx:$gamepadRy:$gamepadLt:$gamepadRt"
        val now = SystemClock.elapsedRealtime()
        if (!force && sig == lastGamepadSig) return
        // Always flush button/zero transitions immediately; cap pure analog jitter at ~120Hz.
        val isZero = buttons == 0 && gamepadLx == 0 && gamepadLy == 0 &&
            gamepadRx == 0 && gamepadRy == 0 && gamepadLt == 0 && gamepadRt == 0
        if (!force && !isZero && (now - lastGamepadEmitMs) < 8L) return
        lastGamepadSig = sig
        lastGamepadEmitMs = now
        val safeName = escapeJsSingleQuoted(lastGamepadDeviceName.ifEmpty { "Gamepad" })
        val js =
            "typeof window.__kukuOnNativeGamepadState==='function'&&" +
                "window.__kukuOnNativeGamepadState($buttons,$gamepadLx,$gamepadLy,$gamepadRx,$gamepadRy,$gamepadLt,$gamepadRt,'$safeName');"
        evaluateJsAsync(wv, js)
    }

    private fun resetNativeGamepadStateAndEmit() {
        synchronized(gamepadLock) {
            val hadAny = gamepadDigitalMask != 0 || gamepadDpadKeyMask != 0 || gamepadHatMask != 0 ||
                gamepadLx != 0 || gamepadLy != 0 || gamepadRx != 0 || gamepadRy != 0 ||
                gamepadLt != 0 || gamepadRt != 0
            if (!hadAny) return
            gamepadDigitalMask = 0
            gamepadDpadKeyMask = 0
            gamepadHatMask = 0
            gamepadLx = 0
            gamepadLy = 0
            gamepadRx = 0
            gamepadRy = 0
            gamepadLt = 0
            gamepadRt = 0
            emitGamepadStateToJsLocked(force = true)
        }
    }

    /**
     * Intercepts physical gamepad button events (`Xbox Wireless Controller`, DualSense, Switch, etc.)
     * in `MainActivity.dispatchKeyEvent`. Consumes events when the remote desktop stage is focused
     * so `BUTTON_B` never triggers Android Back navigation and D-pad never shifts WebView focus.
     */
    fun onGamepadKeyEvent(event: KeyEvent?): Boolean {
        if (event == null) return false
        val action = event.action
        if (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP) return false
        val src = event.source
        val dev = event.device
        val fromGamepadSource =
            (src and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
                (src and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK ||
                isGamepadDevice(dev)
        if (!fromGamepadSource) return false

        val bit = mapAndroidGamepadKeyBit(event.keyCode, fromGamepadDevice = true)
        if (bit == 0) return false

        // Ignore key-repeat noise once the button bit is already latched.
        if (action == KeyEvent.ACTION_DOWN && event.repeatCount > 0) {
            return isRemoteDesktopStageFocused()
        }

        val isDpadKey = bit in (1 shl 12)..(1 shl 15)
        synchronized(gamepadLock) {
            dev?.name?.takeIf { it.isNotBlank() }?.let { lastGamepadDeviceName = it }
            if (isDpadKey) {
                if (action == KeyEvent.ACTION_DOWN) gamepadDpadKeyMask = gamepadDpadKeyMask or bit
                else gamepadDpadKeyMask = gamepadDpadKeyMask and bit.inv()
            } else {
                if (action == KeyEvent.ACTION_DOWN) gamepadDigitalMask = gamepadDigitalMask or bit
                else gamepadDigitalMask = gamepadDigitalMask and bit.inv()
            }
            emitGamepadStateToJsLocked(force = true)
        }
        return isRemoteDesktopStageFocused()
    }

    /**
     * Intercepts physical gamepad analog sticks, triggers (`LTRIGGER`/`BRAKE`, `RTRIGGER`/`GAS`),
     * and D-pad HAT axes (`AXIS_HAT_X`/`AXIS_HAT_Y`) in `MainActivity.dispatchGenericMotionEvent`.
     */
    fun onGamepadMotionEvent(event: MotionEvent?): Boolean {
        if (event == null) return false
        if (event.actionMasked != MotionEvent.ACTION_MOVE) return false
        val src = event.source
        val isJoystick = (src and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK ||
            (src and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD
        if (!isJoystick) return false

        val dev = event.device
        val lx = quantizeAndroidAxis(event, dev, MotionEvent.AXIS_X)
        val ly = quantizeAndroidAxis(event, dev, MotionEvent.AXIS_Y)
        val hasAxisZ = dev?.getMotionRange(MotionEvent.AXIS_Z, src) != null
        val hasAxisRz = dev?.getMotionRange(MotionEvent.AXIS_RZ, src) != null
        val rx = quantizeAndroidAxis(
            event,
            dev,
            if (hasAxisZ) MotionEvent.AXIS_Z else MotionEvent.AXIS_RX,
        )
        val ry = quantizeAndroidAxis(
            event,
            dev,
            if (hasAxisRz) MotionEvent.AXIS_RZ else MotionEvent.AXIS_RY,
        )
        val rawLt = maxOf(
            event.getAxisValue(MotionEvent.AXIS_LTRIGGER),
            event.getAxisValue(MotionEvent.AXIS_BRAKE),
        )
        val rawRt = maxOf(
            event.getAxisValue(MotionEvent.AXIS_RTRIGGER),
            event.getAxisValue(MotionEvent.AXIS_GAS),
        )
        val lt = quantizeAndroidTrigger(rawLt)
        val rt = quantizeAndroidTrigger(rawRt)

        val hatX = event.getAxisValue(MotionEvent.AXIS_HAT_X)
        val hatY = event.getAxisValue(MotionEvent.AXIS_HAT_Y)
        var hatMask = 0
        if (hatY < -0.5f) hatMask = hatMask or (1 shl 12)
        if (hatY > 0.5f) hatMask = hatMask or (1 shl 13)
        if (hatX < -0.5f) hatMask = hatMask or (1 shl 14)
        if (hatX > 0.5f) hatMask = hatMask or (1 shl 15)

        synchronized(gamepadLock) {
            dev?.name?.takeIf { it.isNotBlank() }?.let { lastGamepadDeviceName = it }
            val hatChanged = hatMask != gamepadHatMask
            gamepadHatMask = hatMask
            gamepadLx = lx
            gamepadLy = ly
            gamepadRx = rx
            gamepadRy = ry
            gamepadLt = lt
            gamepadRt = rt
            emitGamepadStateToJsLocked(force = hatChanged)
        }
        return isRemoteDesktopStageFocused()
    }

    private fun isExternalHardwareKeyboard(event: KeyEvent): Boolean {
        if (event.deviceId <= 0 || event.keyCode == KeyEvent.KEYCODE_UNKNOWN) return false
        if ((event.flags and KeyEvent.FLAG_SOFT_KEYBOARD) != 0) return false
        if (event.deviceId == KeyCharacterMap.VIRTUAL_KEYBOARD) return false
        return when (event.keyCode) {
            KeyEvent.KEYCODE_VOLUME_UP,
            KeyEvent.KEYCODE_VOLUME_DOWN,
            KeyEvent.KEYCODE_VOLUME_MUTE,
            KeyEvent.KEYCODE_POWER,
            KeyEvent.KEYCODE_CAMERA,
            KeyEvent.KEYCODE_BRIGHTNESS_UP,
            KeyEvent.KEYCODE_BRIGHTNESS_DOWN -> false
            else -> true
        }
    }

    /**
     * Called from `KukuAccessibilityService.onKeyEvent` (`agent` / `full` flavors when enabled)
     * BEFORE Android `PhoneWindowManager` steals `Win+D`, `Alt+Tab`, or standalone `Win`.
     */
    fun onAccessibilityKeyEvent(event: KeyEvent?): Boolean {
        if (event == null || !isRemoteDesktopStageFocused()) return false
        if (!isExternalHardwareKeyboard(event)) return false
        val action = event.action
        if (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP) return false
        val w3cCode = androidKeyCodeToW3cCode(event.keyCode) ?: return false

        // Intercept system-stolen modifier/navigation chords (Meta/Win, Alt+Tab, Esc, Function keys,
        // Ctrl/Alt/Meta combos) at the Accessibility layer while letting plain typing take the
        // lower-latency Activity path unless modifiers are held.
        val hasSysMod = event.isMetaPressed || event.isAltPressed || event.isCtrlPressed
        val isModifierOrSystemKey = when (event.keyCode) {
            KeyEvent.KEYCODE_META_LEFT,
            KeyEvent.KEYCODE_META_RIGHT,
            KeyEvent.KEYCODE_ALT_LEFT,
            KeyEvent.KEYCODE_ALT_RIGHT,
            KeyEvent.KEYCODE_CTRL_LEFT,
            KeyEvent.KEYCODE_CTRL_RIGHT,
            KeyEvent.KEYCODE_TAB,
            KeyEvent.KEYCODE_ESCAPE -> true
            else -> event.keyCode in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12
        }
        if (!hasSysMod && !isModifierOrSystemKey) return false

        lastA11yKeyCode.set(event.keyCode)
        lastA11yAction.set(action)
        lastA11yHandledAtMs.set(SystemClock.elapsedRealtime())
        dispatchHardwareKeyToJs(event, w3cCode)
        return true
    }

    /**
     * Called from `MainActivity.dispatchKeyEvent` across ALL flavors (`controller`, `agent`, `full`).
     * Prevents Android IMEs from blanking `KeyboardEvent.code` on physical keyboard shortcuts and
     * prevents `ESC` from navigating Back out of the remote desktop stage.
     */
    fun onActivityKeyEvent(event: KeyEvent?): Boolean {
        if (event == null || !isRemoteDesktopStageFocused()) return false
        if (!isExternalHardwareKeyboard(event)) return false
        val action = event.action
        if (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP) return false

        val now = SystemClock.elapsedRealtime()
        if (lastA11yKeyCode.get() == event.keyCode &&
            lastA11yAction.get() == action &&
            (now - lastA11yHandledAtMs.get()) <= 45L
        ) {
            return true
        }

        val w3cCode = androidKeyCodeToW3cCode(event.keyCode) ?: return false
        val hasChordMod = event.isMetaPressed || event.isAltPressed || event.isCtrlPressed
        val shouldBypassIme = hasChordMod || when (event.keyCode) {
            KeyEvent.KEYCODE_META_LEFT,
            KeyEvent.KEYCODE_META_RIGHT,
            KeyEvent.KEYCODE_ALT_LEFT,
            KeyEvent.KEYCODE_ALT_RIGHT,
            KeyEvent.KEYCODE_CTRL_LEFT,
            KeyEvent.KEYCODE_CTRL_RIGHT,
            KeyEvent.KEYCODE_SHIFT_LEFT,
            KeyEvent.KEYCODE_SHIFT_RIGHT,
            KeyEvent.KEYCODE_TAB,
            KeyEvent.KEYCODE_ESCAPE,
            KeyEvent.KEYCODE_DPAD_UP,
            KeyEvent.KEYCODE_DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_LEFT,
            KeyEvent.KEYCODE_DPAD_RIGHT,
            KeyEvent.KEYCODE_MOVE_HOME,
            KeyEvent.KEYCODE_MOVE_END,
            KeyEvent.KEYCODE_PAGE_UP,
            KeyEvent.KEYCODE_PAGE_DOWN,
            KeyEvent.KEYCODE_INSERT,
            KeyEvent.KEYCODE_FORWARD_DEL,
            KeyEvent.KEYCODE_SYSRQ,
            KeyEvent.KEYCODE_SCROLL_LOCK,
            KeyEvent.KEYCODE_BREAK,
            KeyEvent.KEYCODE_MENU -> true
            else -> event.keyCode in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12
        }
        if (!shouldBypassIme) return false

        dispatchHardwareKeyToJs(event, w3cCode)
        return true
    }

    /**
     * Observes `MainActivity.dispatchKeyEvent` on Android TV for mouse right-click events that the
     * platform delivers as `KeyEvent.KEYCODE_BACK` from `InputDevice.SOURCE_MOUSE`.
     *
     * Strictly preserves:
     * - Non-TV Android tablets/phones (`!isAndroidTv` -> returns `false`).
     * - TV remote D-pad Back (`!ev.isFromSource(SOURCE_MOUSE)` or `ev.isFromSource(SOURCE_DPAD)` -> returns `false`).
     * - Non-session Back navigation (`!isRemoteDesktopStageFocused()` on `ACTION_DOWN` -> returns `false`).
     *
     * Deduplicates within [RIGHT_CLICK_DEDUP_WINDOW_MS] (80ms) against recent `MotionEvent`
     * `BUTTON_BACK` / `BUTTON_SECONDARY` transitions so right-click is not double-fired, and
     * dispatches `window.__kukuOnNativeMouseButton(2, pressed)` asynchronously on the main looper
     * so synchronous `dispatchKeyEvent` never blocks on `evaluateJavascript`.
     */
    fun observeKeyEvent(ev: KeyEvent?): Boolean {
        if (ev == null || !isAndroidTv) return false
        if (ev.keyCode != KeyEvent.KEYCODE_BACK) return false
        if (!ev.isFromSource(InputDevice.SOURCE_MOUSE)) return false
        if (ev.isFromSource(InputDevice.SOURCE_DPAD)) return false

        val action = ev.action
        if (action != KeyEvent.ACTION_DOWN && action != KeyEvent.ACTION_UP) return false

        val now = SystemClock.elapsedRealtime()
        if (action == KeyEvent.ACTION_DOWN) {
            if (!isRemoteDesktopStageFocused()) return false
            if (ev.repeatCount == 0) {
                val lastDown = lastMotionRightDownAtMs.get()
                val isDuplicate = lastDown >= 0L && (now - lastDown) in 0L..RIGHT_CLICK_DEDUP_WINDOW_MS
                if (!isDuplicate) {
                    nativeRightBtnKeyDownSent.set(true)
                    dispatchNativeMouseButtonToJs(button = 2, pressed = true)
                }
            }
            return true
        }

        val hadDownSent = nativeRightBtnKeyDownSent.compareAndSet(true, false)
        if (!hadDownSent && !isRemoteDesktopStageFocused()) return false
        val lastUp = lastMotionRightUpAtMs.get()
        val isDuplicate = lastUp >= 0L && (now - lastUp) in 0L..RIGHT_CLICK_DEDUP_WINDOW_MS
        if (!isDuplicate) {
            dispatchNativeMouseButtonToJs(button = 2, pressed = false)
        }
        return true
    }

    /**
     * Observes `MainActivity.dispatchTouchEvent` & `dispatchGenericMotionEvent` to tag external
     * trackpad / Bluetooth mouse pointer clicks (`SOURCE_MOUSE` / `SOURCE_TOUCHPAD` / `TOOL_TYPE_MOUSE`
     * / non-zero `buttonState`) so WebView doesn't misroute `TOOL_TYPE_FINGER` trackpad clicks into
     * phone virtual-trackpad relative touch mode, remaps `BUTTON_BACK` -> `BUTTON_SECONDARY` strictly
     * on Android TV, and clears stale button masks on hover enter/exit/cancel when idle.
     */
    fun observePointerMotion(ev: MotionEvent?): Boolean {
        if (ev == null) return false
        // MainActivity calls us before WebView handles DOWN. Leave native scrolling,
        // hover, hardware trackpads and the rest of the app on their normal paths.
        if (ev.actionMasked == MotionEvent.ACTION_DOWN &&
            ev.isFromSource(InputDevice.SOURCE_TOUCHSCREEN) &&
            ev.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER &&
            isRemoteDesktopStageFocused()
        ) {
            webViewRef?.get()?.let { view ->
                if (view.isAttachedToWindow) {
                    touchSlopPx = ViewConfiguration.get(view.context).scaledTouchSlop
                    view.requestUnbufferedDispatch(ev)
                }
            }
        }
        val src = ev.source
        val isMouseOrTrackpad =
            (src and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE ||
                (src and InputDevice.SOURCE_TOUCHPAD) == InputDevice.SOURCE_TOUCHPAD ||
                (ev.pointerCount > 0 && ev.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) ||
                ev.buttonState != 0
        if (!isMouseOrTrackpad) return false

        val action = ev.actionMasked
        if (action == MotionEvent.ACTION_HOVER_ENTER ||
            action == MotionEvent.ACTION_DOWN ||
            action == MotionEvent.ACTION_BUTTON_PRESS
        ) {
            webViewRef?.get()?.let { syncAndroidTvFlag(it) }
        }

        val mappedButtons = normalizeButtonState(ev.buttonState)
        val prevMapped = lastMappedButtons.getAndSet(mappedButtons)
        val now = SystemClock.elapsedRealtime()
        val actionBtn = if (action == MotionEvent.ACTION_BUTTON_PRESS || action == MotionEvent.ACTION_BUTTON_RELEASE) {
            ev.actionButton
        } else {
            0
        }
        val isRightActionBtn = actionBtn == MotionEvent.BUTTON_SECONDARY ||
            (isAndroidTv && actionBtn == MotionEvent.BUTTON_BACK)

        if (action == MotionEvent.ACTION_BUTTON_PRESS && isRightActionBtn) {
            lastMotionRightDownAtMs.set(now)
        } else if (action == MotionEvent.ACTION_BUTTON_RELEASE && isRightActionBtn) {
            lastMotionRightUpAtMs.set(now)
        } else if ((mappedButtons and MotionEvent.BUTTON_SECONDARY) != 0 &&
            (prevMapped and MotionEvent.BUTTON_SECONDARY) == 0
        ) {
            lastMotionRightDownAtMs.set(now)
        } else if ((prevMapped and MotionEvent.BUTTON_SECONDARY) != 0 &&
            (mappedButtons and MotionEvent.BUTTON_SECONDARY) == 0
        ) {
            lastMotionRightUpAtMs.set(now)
        }

        when (action) {
            MotionEvent.ACTION_DOWN,
            MotionEvent.ACTION_MOVE,
            MotionEvent.ACTION_BUTTON_PRESS -> {
                pushTrackpadFlagToJs(true, mappedButtons)
            }
            MotionEvent.ACTION_UP,
            MotionEvent.ACTION_BUTTON_RELEASE -> {
                pushTrackpadFlagToJs(mappedButtons != 0, mappedButtons)
            }
            MotionEvent.ACTION_CANCEL -> {
                lastMappedButtons.set(0)
                pushTrackpadFlagToJs(false, 0)
            }
            MotionEvent.ACTION_HOVER_ENTER,
            MotionEvent.ACTION_HOVER_EXIT -> {
                if (mappedButtons == 0) {
                    lastMappedButtons.set(0)
                    pushTrackpadFlagToJs(false, 0)
                }
            }
        }
        return false
    }

    private fun pushTrackpadFlagToJs(active: Boolean, buttonState: Int) {
        val wv = webViewRef?.get() ?: return
        val packed = (buttonState shl 1) or (if (active) 1 else 0)
        if (lastTrackpadFlagWebViewRef?.get() === wv && lastTrackpadFlagState.get() == packed) {
            return
        }
        lastTrackpadFlagWebViewRef = WeakReference(wv)
        lastTrackpadFlagState.set(packed)
        val js =
            "window.__kukuIsAndroidTv=${if (isAndroidTv) "true" else "false"};" +
                "window.__kukuExternalTrackpadTouchActive=${if (active) "true" else "false"};" +
                "window.__kukuExternalTrackpadButtons=$buttonState;"
        evaluateJsAsync(wv, js)
    }

    private fun dispatchNativeMouseButtonToJs(button: Int, pressed: Boolean) {
        val wv = webViewRef?.get() ?: return
        val js =
            "typeof window.__kukuOnNativeMouseButton==='function'&&" +
                "window.__kukuOnNativeMouseButton($button,$pressed);"
        evaluateJsAsync(wv, js)
    }

    private fun dispatchHardwareKeyToJs(event: KeyEvent, w3cCode: String) {
        val wv = webViewRef?.get() ?: return
        val down = event.action == KeyEvent.ACTION_DOWN
        val repeat = down && event.repeatCount > 0
        val ctrl = event.isCtrlPressed ||
            event.keyCode == KeyEvent.KEYCODE_CTRL_LEFT ||
            event.keyCode == KeyEvent.KEYCODE_CTRL_RIGHT
        val shift = event.isShiftPressed ||
            event.keyCode == KeyEvent.KEYCODE_SHIFT_LEFT ||
            event.keyCode == KeyEvent.KEYCODE_SHIFT_RIGHT
        val alt = event.isAltPressed ||
            event.keyCode == KeyEvent.KEYCODE_ALT_LEFT ||
            event.keyCode == KeyEvent.KEYCODE_ALT_RIGHT
        val meta = event.isMetaPressed ||
            event.keyCode == KeyEvent.KEYCODE_META_LEFT ||
            event.keyCode == KeyEvent.KEYCODE_META_RIGHT
        val caps = event.isCapsLockOn
        val js =
            "typeof window.__kukuOnNativeHardwareKey==='function'&&" +
                "window.__kukuOnNativeHardwareKey('$w3cCode',$down,$repeat,$ctrl,$shift,$alt,$meta,$caps);"
        evaluateJsAsync(wv, js)
    }

    private fun androidKeyCodeToW3cCode(keyCode: Int): String? = when (keyCode) {
        in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> {
            val ch = ('A'.code + (keyCode - KeyEvent.KEYCODE_A)).toChar()
            "Key$ch"
        }
        in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> {
            val d = keyCode - KeyEvent.KEYCODE_0
            "Digit$d"
        }
        KeyEvent.KEYCODE_ENTER -> "Enter"
        KeyEvent.KEYCODE_NUMPAD_ENTER -> "NumpadEnter"
        KeyEvent.KEYCODE_ESCAPE -> "Escape"
        KeyEvent.KEYCODE_DEL -> "Backspace"
        KeyEvent.KEYCODE_FORWARD_DEL -> "Delete"
        KeyEvent.KEYCODE_TAB -> "Tab"
        KeyEvent.KEYCODE_SPACE -> "Space"
        KeyEvent.KEYCODE_MINUS -> "Minus"
        KeyEvent.KEYCODE_EQUALS -> "Equal"
        KeyEvent.KEYCODE_LEFT_BRACKET -> "BracketLeft"
        KeyEvent.KEYCODE_RIGHT_BRACKET -> "BracketRight"
        KeyEvent.KEYCODE_BACKSLASH -> "Backslash"
        KeyEvent.KEYCODE_SEMICOLON -> "Semicolon"
        KeyEvent.KEYCODE_APOSTROPHE -> "Quote"
        KeyEvent.KEYCODE_GRAVE -> "Backquote"
        KeyEvent.KEYCODE_COMMA -> "Comma"
        KeyEvent.KEYCODE_PERIOD -> "Period"
        KeyEvent.KEYCODE_SLASH -> "Slash"
        KeyEvent.KEYCODE_CAPS_LOCK -> "CapsLock"
        KeyEvent.KEYCODE_F1 -> "F1"
        KeyEvent.KEYCODE_F2 -> "F2"
        KeyEvent.KEYCODE_F3 -> "F3"
        KeyEvent.KEYCODE_F4 -> "F4"
        KeyEvent.KEYCODE_F5 -> "F5"
        KeyEvent.KEYCODE_F6 -> "F6"
        KeyEvent.KEYCODE_F7 -> "F7"
        KeyEvent.KEYCODE_F8 -> "F8"
        KeyEvent.KEYCODE_F9 -> "F9"
        KeyEvent.KEYCODE_F10 -> "F10"
        KeyEvent.KEYCODE_F11 -> "F11"
        KeyEvent.KEYCODE_F12 -> "F12"
        KeyEvent.KEYCODE_SYSRQ -> "PrintScreen"
        KeyEvent.KEYCODE_SCROLL_LOCK -> "ScrollLock"
        KeyEvent.KEYCODE_BREAK -> "Pause"
        KeyEvent.KEYCODE_INSERT -> "Insert"
        KeyEvent.KEYCODE_MOVE_HOME -> "Home"
        KeyEvent.KEYCODE_PAGE_UP -> "PageUp"
        KeyEvent.KEYCODE_MOVE_END -> "End"
        KeyEvent.KEYCODE_PAGE_DOWN -> "PageDown"
        KeyEvent.KEYCODE_DPAD_RIGHT -> "ArrowRight"
        KeyEvent.KEYCODE_DPAD_LEFT -> "ArrowLeft"
        KeyEvent.KEYCODE_DPAD_DOWN -> "ArrowDown"
        KeyEvent.KEYCODE_DPAD_UP -> "ArrowUp"
        KeyEvent.KEYCODE_NUM_LOCK -> "NumLock"
        KeyEvent.KEYCODE_NUMPAD_DIVIDE -> "NumpadDivide"
        KeyEvent.KEYCODE_NUMPAD_MULTIPLY -> "NumpadMultiply"
        KeyEvent.KEYCODE_NUMPAD_SUBTRACT -> "NumpadSubtract"
        KeyEvent.KEYCODE_NUMPAD_ADD -> "NumpadAdd"
        KeyEvent.KEYCODE_NUMPAD_0 -> "Numpad0"
        KeyEvent.KEYCODE_NUMPAD_1 -> "Numpad1"
        KeyEvent.KEYCODE_NUMPAD_2 -> "Numpad2"
        KeyEvent.KEYCODE_NUMPAD_3 -> "Numpad3"
        KeyEvent.KEYCODE_NUMPAD_4 -> "Numpad4"
        KeyEvent.KEYCODE_NUMPAD_5 -> "Numpad5"
        KeyEvent.KEYCODE_NUMPAD_6 -> "Numpad6"
        KeyEvent.KEYCODE_NUMPAD_7 -> "Numpad7"
        KeyEvent.KEYCODE_NUMPAD_8 -> "Numpad8"
        KeyEvent.KEYCODE_NUMPAD_9 -> "Numpad9"
        KeyEvent.KEYCODE_NUMPAD_DOT -> "NumpadDecimal"
        KeyEvent.KEYCODE_MENU -> "ContextMenu"
        KeyEvent.KEYCODE_CTRL_LEFT -> "ControlLeft"
        KeyEvent.KEYCODE_SHIFT_LEFT -> "ShiftLeft"
        KeyEvent.KEYCODE_ALT_LEFT -> "AltLeft"
        KeyEvent.KEYCODE_META_LEFT -> "MetaLeft"
        KeyEvent.KEYCODE_CTRL_RIGHT -> "ControlRight"
        KeyEvent.KEYCODE_SHIFT_RIGHT -> "ShiftRight"
        KeyEvent.KEYCODE_ALT_RIGHT -> "AltRight"
        KeyEvent.KEYCODE_META_RIGHT -> "MetaRight"
        else -> null
    }
}
