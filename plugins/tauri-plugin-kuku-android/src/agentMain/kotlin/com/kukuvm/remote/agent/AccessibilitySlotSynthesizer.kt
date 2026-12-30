package com.kukuvm.remote.agent

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.accessibilityservice.GestureDescription.StrokeDescription
import android.graphics.Path
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.Process
import android.os.SystemClock
import android.view.ViewConfiguration
import kotlin.math.hypot

enum class PointerPhase {
    DOWN,
    MOVE,
    UP,
    CANCEL,
}

enum class GlobalNavAction {
    BACK,
    HOME,
    RECENTS,
    LOCK_SCREEN,
    NOTIFICATIONS,
}

/**
 * Dedicated-thread, zero-cancel Android `AccessibilityService` touch, multi-touch, and smooth
 * mouse-wheel / trackpad scroll synthesizer.
 *
 * Key reliability guarantees:
 * 1. Runs all `dispatchGesture` calls & `GestureResultCallback` continuations on a dedicated
 *    `THREAD_PRIORITY_URGENT_DISPLAY` `HandlerThread` so Chromium WebView UI work on
 *    `Looper.getMainLooper()` never delays gesture callbacks or causes `ACTION_CANCEL`.
 * 2. Coalesces rapid 120Hz `MOVE` packets through intermediate `waypoints` into smooth curved
 *    `Path` segments over `28ms` `willContinue = true` slices (interpolated at native VSync by
 *    Android's `MotionEventGenerator`) without ever cancelling in-flight strokes.
 * 3. Preserves every `UP` event even during rapid double-taps (`queuedReDown` / `queuedReUp`),
 *    and terminates cancelled strokes gracefully with `willContinue = false` so other active
 *    multi-touch fingers are never interrupted.
 * 4. Synthesizes desktop mouse wheel & trackpad `OP_INPUT_WHEEL_SCROLL` packets into continuous,
 *    pointer-anchored vertical/horizontal swipe strokes on reserved slot `SCROLL_SLOT`.
 */
class AccessibilitySlotSynthesizer(
    private val service: AccessibilityService,
) {
    private class SlotState {
        var active: Boolean = false
        var pendingUp: Boolean = false
        var downDispatched: Boolean = false
        var suppressedUntilUp: Boolean = false
        var queuedReDown: Boolean = false
        var queuedReUp: Boolean = false
        var queuedDownX: Float = 0f
        var queuedDownY: Float = 0f
        var downAtMs: Long = 0L
        var downX: Float = 0f
        var downY: Float = 0f
        var lastSentX: Float = 0f
        var lastSentY: Float = 0f
        var targetX: Float = 0f
        var targetY: Float = 0f
        val waypoints = ArrayDeque<Pair<Float, Float>>(MAX_WAYPOINTS_PER_SLICE)
        var stroke: StrokeDescription? = null

        fun clearAll() {
            active = false
            pendingUp = false
            downDispatched = false
            suppressedUntilUp = false
            queuedReDown = false
            queuedReUp = false
            waypoints.clear()
            stroke = null
        }

        fun appendWaypoint(x: Float, y: Float) {
            val ref = waypoints.lastOrNull() ?: (lastSentX to lastSentY)
            if (hypot(x - ref.first, y - ref.second) < MIN_WAYPOINT_STEP_PX) {
                return
            }
            if (waypoints.size >= MAX_WAYPOINTS_PER_SLICE) {
                waypoints.removeFirst()
            }
            waypoints.addLast(x to y)
        }
    }

    private val lock = Any()
    // Always acquired outside `lock`; NEVER acquire `dispatchLock` while holding `lock`.
    private val dispatchLock = Any()
    private val slots = Array(MAX_SLOTS) { SlotState() }
    private val gestureThread = HandlerThread(
        "kuku-a11y-gesture",
        Process.THREAD_PRIORITY_URGENT_DISPLAY,
    ).apply { start() }
    private val gestureHandler = Handler(gestureThread.looper)
    private var pumpScheduled = false
    private var gestureInFlight = false
    private var gestureEpoch: Long = 0L
    private var inFlightStartedMs = 0L
    private var lastClosingGestureEndMs = 0L
    private var scrollCarryDx = 0f
    private var scrollCarryDy = 0f
    private var scrollMinX = 120f
    private var scrollMaxX = 960f
    private var scrollMinY = 240f
    private var scrollMaxY = 2160f

    @Volatile
    private var lastDisplayMaxX = 1079f

    @Volatile
    private var lastDisplayMaxY = 2399f

    @Volatile
    private var lastScrollEventUptimeMs = 0L

    private fun nudgeInBoundsX(x: Float, anchorX: Float = x): Float {
        val maxX = lastDisplayMaxX
        return if (x > anchorX + 0.25f) {
            (x - 0.5f).coerceAtLeast(0f)
        } else if (x + 0.5f <= maxX) {
            x + 0.5f
        } else {
            (x - 0.5f).coerceAtLeast(0f)
        }
    }

    private fun collectClosingStrokesLocked(): GestureDescription? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return null
        var builder: GestureDescription.Builder? = null
        for (s in slots) {
            val prevStroke = s.stroke ?: continue
            val sx = s.lastSentX
            val sy = s.lastSentY
            val safeMaxX = lastDisplayMaxX.coerceAtLeast(sx)
            val ex = if (sx > s.targetX + 0.25f) {
                (sx - 0.5f).coerceAtLeast(0f)
            } else if (sx + 0.5f <= safeMaxX) {
                sx + 0.5f
            } else {
                (sx - 0.5f).coerceAtLeast(0f)
            }
            val path = Path().apply {
                moveTo(sx, sy)
                lineTo(ex, sy)
            }
            val b = builder ?: GestureDescription.Builder().also { builder = it }
            runCatching {
                b.addStroke(prevStroke.continueStroke(path, 0L, FINAL_SLICE_MS, false))
            }
        }
        return builder?.let { runCatching { it.build() }.getOrNull() }
    }

    private val touchSlopPx: Float by lazy {
        runCatching { ViewConfiguration.get(service).scaledTouchSlop.toFloat() }
            .getOrDefault(24f)
            .coerceAtLeast(16f)
    }

    private val minScrollSwipePx: Float by lazy {
        (touchSlopPx * 2.5f).coerceAtLeast(56f)
    }

    private val minEdgeCarryPx: Float by lazy {
        maxOf(24f, touchSlopPx)
    }

    private val pumpRunnable = Runnable {
        synchronized(lock) {
            pumpScheduled = false
        }
        pumpNextSlice()
    }

    private val scrollIdleReleaseRunnable = Runnable {
        var shouldPump = false
        synchronized(lock) {
            if (SystemClock.uptimeMillis() - lastScrollEventUptimeMs < SCROLL_IDLE_RELEASE_MS - 10L) {
                return@Runnable
            }
            val s = slots[SCROLL_SLOT]
            scrollCarryDx = 0f
            scrollCarryDy = 0f
            s.queuedReDown = false
            s.queuedReUp = false
            if (s.active && !s.pendingUp) {
                s.pendingUp = true
                if (!gestureInFlight) {
                    shouldPump = true
                }
            }
        }
        if (shouldPump) {
            synchronized(lock) {
                pumpScheduled = false
            }
            pumpNextSlice()
        }
    }

    private val safetyResetRunnable = Runnable {
        var resetNeeded = false
        var closingGesture: GestureDescription? = null
        synchronized(lock) {
            if (gestureInFlight && SystemClock.uptimeMillis() - inFlightStartedMs >= SAFETY_RESET_MS - 30L) {
                gestureEpoch++
                closingGesture = collectClosingStrokesLocked()
                if (closingGesture != null) {
                    lastClosingGestureEndMs = SystemClock.uptimeMillis() + FINAL_SLICE_MS
                }
                gestureInFlight = false
                for (i in slots.indices) {
                    val s = slots[i]
                    if (i == SCROLL_SLOT) {
                        s.clearAll()
                        scrollCarryDx = 0f
                        scrollCarryDy = 0f
                        continue
                    }
                    s.stroke = null
                    s.waypoints.clear()
                    if (s.pendingUp) {
                        promoteQueuedDownOrResetLocked(i, s)
                    }
                }
                resetNeeded = hasPendingWorkLocked()
            }
        }
        if (closingGesture != null) {
            synchronized(dispatchLock) {
                runCatching { service.dispatchGesture(closingGesture, null, gestureHandler) }
            }
        }
        if (resetNeeded) {
            if (closingGesture != null) {
                synchronized(lock) {
                    if (!pumpScheduled) {
                        pumpScheduled = true
                        gestureHandler.postDelayed(pumpRunnable, FINAL_SLICE_MS + INTER_GESTURE_GAP_MS)
                    }
                }
            } else {
                pumpNextSlice()
            }
        }
    }

    fun dispatchPointer(
        pointerId: Int,
        phase: PointerPhase,
        xPx: Float,
        yPx: Float,
        displayWidthPx: Int = 1080,
        displayHeightPx: Int = 2400,
    ): Boolean {
        if (!xPx.isFinite() || !yPx.isFinite()) return false
        val maxW = (displayWidthPx - 1).coerceAtLeast(1).toFloat()
        val maxH = (displayHeightPx - 1).coerceAtLeast(1).toFloat()
        lastDisplayMaxX = maxW
        lastDisplayMaxY = maxH
        val sx = xPx.coerceIn(1f, maxW)
        val sy = yPx.coerceIn(1f, maxH)

        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            return dispatchLegacyTapFallback(phase, sx, sy)
        }
        val idx = (pointerId and 0x7fffffff) % USER_TOUCH_SLOTS
        var scheduleDelayMs = -1L
        var promoteImmediate = false

        synchronized(lock) {
            val s = slots[idx]
            when (phase) {
                PointerPhase.DOWN -> {
                    s.suppressedUntilUp = false
                    if (s.pendingUp) {
                        // Never overwrite an un-flushed UP! Queue the re-down cleanly for the next slice.
                        s.queuedReDown = true
                        s.queuedReUp = false
                        s.queuedDownX = sx
                        s.queuedDownY = sy
                    } else {
                        s.active = true
                        s.pendingUp = false
                        s.queuedReDown = false
                        s.queuedReUp = false
                        s.targetX = sx
                        s.targetY = sy
                        if (s.stroke == null) {
                            s.downDispatched = false
                            s.downAtMs = SystemClock.uptimeMillis()
                            s.downX = sx
                            s.downY = sy
                            s.lastSentX = sx
                            s.lastSentY = sy
                            s.waypoints.clear()
                        } else {
                            s.appendWaypoint(sx, sy)
                        }
                    }
                    val otherUserActive = (0 until USER_TOUCH_SLOTS).any { other ->
                        other != idx && (slots[other].active || slots[other].stroke != null)
                    }
                    if (!gestureInFlight) {
                        if (otherUserActive) {
                            pumpScheduled = true
                            promoteImmediate = true
                        } else if (!pumpScheduled) {
                            pumpScheduled = true
                            scheduleDelayMs = if (s.pendingUp) 0L else TAP_COALESCE_MS
                        }
                    }
                }
                PointerPhase.MOVE -> {
                    if (s.suppressedUntilUp) {
                        return true
                    }
                    if (s.pendingUp && s.queuedReDown) {
                        s.queuedDownX = sx
                        s.queuedDownY = sy
                    } else {
                        if (!s.active) {
                            s.active = true
                            s.pendingUp = false
                            s.downDispatched = false
                            s.downAtMs = SystemClock.uptimeMillis()
                            s.downX = sx
                            s.downY = sy
                            s.lastSentX = sx
                            s.lastSentY = sy
                            s.waypoints.clear()
                        }
                        s.appendWaypoint(sx, sy)
                        s.targetX = sx
                        s.targetY = sy
                    }
                    if (!gestureInFlight) {
                        if (s.stroke == null && hypot(sx - s.downX, sy - s.downY) >= DRAG_SLOP_PX) {
                            pumpScheduled = true
                            promoteImmediate = true
                        } else if (!pumpScheduled) {
                            pumpScheduled = true
                            scheduleDelayMs = 0L
                        }
                    }
                }
                PointerPhase.UP -> {
                    if (s.suppressedUntilUp) {
                        s.clearAll()
                        return true
                    }
                    if (s.pendingUp && s.queuedReDown) {
                        s.queuedDownX = sx
                        s.queuedDownY = sy
                        s.queuedReUp = true
                    } else if (s.active) {
                        s.appendWaypoint(sx, sy)
                        s.targetX = sx
                        s.targetY = sy
                        s.pendingUp = true
                    } else {
                        s.active = true
                        s.pendingUp = true
                        s.downDispatched = false
                        s.downAtMs = SystemClock.uptimeMillis()
                        s.downX = sx
                        s.downY = sy
                        s.lastSentX = sx
                        s.lastSentY = sy
                        s.targetX = sx
                        s.targetY = sy
                        s.waypoints.clear()
                    }
                    if (!gestureInFlight) {
                        pumpScheduled = true
                        promoteImmediate = true
                    }
                }
                PointerPhase.CANCEL -> {
                    s.suppressedUntilUp = false
                    s.queuedReDown = false
                    s.queuedReUp = false
                    s.waypoints.clear()
                    if (s.stroke != null) {
                        // Finish in-flight stroke gracefully with `willContinue = false` so Android
                        // does not cancel other concurrent multi-touch fingers!
                        s.targetX = s.lastSentX
                        s.targetY = s.lastSentY
                        s.pendingUp = true
                        if (!gestureInFlight && !pumpScheduled) {
                            pumpScheduled = true
                            promoteImmediate = true
                        }
                    } else {
                        s.clearAll()
                        return true
                    }
                }
            }
        }

        scheduleOrPromotePump(promoteImmediate, scheduleDelayMs)
        return true
    }

    private data class ScrollSwipeSpan(
        val startX: Float,
        val startY: Float,
        val endX: Float,
        val endY: Float,
    )

    private fun computeExtendedScrollSpan(
        startX: Float,
        startY: Float,
        dx: Float,
        dy: Float,
        minX: Float,
        maxX: Float,
        minY: Float,
        maxY: Float,
    ): ScrollSwipeSpan {
        var sx = startX.coerceIn(minX, maxX)
        var sy = startY.coerceIn(minY, maxY)
        val mag = hypot(dx, dy)
        if (!mag.isFinite() || mag <= 0f) {
            return ScrollSwipeSpan(sx, sy, sx, sy)
        }
        val ux = dx / mag
        val uy = dy / mag
        val extendedMag = (mag + touchSlopPx * 1.5f).coerceAtLeast(minScrollSwipePx)
        val nextX = (sx + ux * extendedMag).coerceIn(minX, maxX)
        val nextY = (sy + uy * extendedMag).coerceIn(minY, maxY)
        if (hypot(nextX - sx, nextY - sy) < minScrollSwipePx) {
            sx = (nextX - ux * minScrollSwipePx).coerceIn(minX, maxX)
            sy = (nextY - uy * minScrollSwipePx).coerceIn(minY, maxY)
        }
        return ScrollSwipeSpan(sx, sy, nextX, nextY)
    }

    fun dispatchScroll(
        anchorXPx: Float,
        anchorYPx: Float,
        deltaXPx: Float,
        deltaYPx: Float,
        displayWidthPx: Int = 1080,
        displayHeightPx: Int = 2400,
    ): Boolean {
        val deltaMag = hypot(deltaXPx, deltaYPx)
        if (!deltaMag.isFinite() || deltaMag < 2f) return true
        val dispW = displayWidthPx.coerceAtLeast(360).toFloat()
        val dispH = displayHeightPx.coerceAtLeast(360).toFloat()
        lastDisplayMaxX = (dispW - 1f).coerceAtLeast(1f)
        lastDisplayMaxY = (dispH - 1f).coerceAtLeast(1f)
        val minX = (dispW * 0.10f).coerceAtLeast(8f)
        val maxX = (dispW * 0.90f).coerceAtLeast(minX + 16f)
        val minY = (dispH * 0.12f).coerceAtLeast(8f)
        val maxY = (dispH * 0.88f).coerceAtLeast(minY + 16f)
        val anchorMarginX = minOf(minScrollSwipePx + 8f, (maxX - minX) * 0.35f)
        val anchorMarginY = minOf(minScrollSwipePx + 8f, (maxY - minY) * 0.35f)
        val ax = anchorXPx.coerceIn(minX + anchorMarginX, maxX - anchorMarginX)
        val ay = anchorYPx.coerceIn(minY + anchorMarginY, maxY - anchorMarginY)

        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            var endX = (ax + deltaXPx).coerceIn(minX, maxX)
            val endY = (ay + deltaYPx).coerceIn(minY, maxY)
            if (hypot(endX - ax, endY - ay) < 0.4f) {
                endX = nudgeInBoundsX(ax)
            }
            val path = Path().apply {
                moveTo(ax, ay)
                lineTo(endX, endY)
            }
            val gesture = GestureDescription.Builder()
                .addStroke(StrokeDescription(path, 0L, FLICK_DURATION_MS))
                .build()
            return runCatching { service.dispatchGesture(gesture, null, gestureHandler) }.getOrDefault(false)
        }

        var promoteImmediate = false
        synchronized(lock) {
            scrollMinX = minX
            scrollMaxX = maxX
            scrollMinY = minY
            scrollMaxY = maxY
            lastScrollEventUptimeMs = SystemClock.uptimeMillis()
            val s = slots[SCROLL_SLOT]

            if (s.pendingUp) {
                s.queuedReDown = true
                s.queuedReUp = false
                s.queuedDownX = ax
                s.queuedDownY = ay
                scrollCarryDx = (scrollCarryDx + deltaXPx).coerceIn(-dispW * 0.75f, dispW * 0.75f)
                scrollCarryDy = (scrollCarryDy + deltaYPx).coerceIn(-dispH * 0.75f, dispH * 0.75f)
            } else if (!s.active) {
                // Extend initial stroke well past real ViewConfiguration touchSlop so Android
                // never classifies the start of a wheel scroll as a tap.
                val span = computeExtendedScrollSpan(
                    ax,
                    ay,
                    deltaXPx,
                    deltaYPx,
                    minX,
                    maxX,
                    minY,
                    maxY,
                )
                s.active = true
                s.pendingUp = false
                s.queuedReDown = false
                s.queuedReUp = false
                s.downAtMs = SystemClock.uptimeMillis()
                s.downX = span.startX
                s.downY = span.startY
                s.lastSentX = span.startX
                s.lastSentY = span.startY
                s.waypoints.clear()
                s.appendWaypoint(span.endX, span.endY)
                s.targetX = span.endX
                s.targetY = span.endY
                scrollCarryDx = 0f
                scrollCarryDy = 0f
            } else {
                val rawNextX = s.targetX + deltaXPx
                val rawNextY = s.targetY + deltaYPx
                val clampedX = rawNextX.coerceIn(minX, maxX)
                val clampedY = rawNextY.coerceIn(minY, maxY)
                s.appendWaypoint(clampedX, clampedY)
                s.targetX = clampedX
                s.targetY = clampedY

                val remX = rawNextX - clampedX
                val remY = rawNextY - clampedY
                if (remX != 0f) {
                    scrollCarryDx = (scrollCarryDx + remX).coerceIn(-dispW * 0.6f, dispW * 0.6f)
                } else if (deltaXPx != 0f) {
                    scrollCarryDx = 0f
                }
                if (remY != 0f) {
                    scrollCarryDy = (scrollCarryDy + remY).coerceIn(-dispH * 0.6f, dispH * 0.6f)
                } else if (deltaYPx != 0f) {
                    scrollCarryDy = 0f
                }
                if (hypot(scrollCarryDx, scrollCarryDy) >= minEdgeCarryPx) {
                    // Virtual finger reached scrollable edge: lift cleanly and continue from anchor!
                    s.pendingUp = true
                    s.queuedReDown = true
                    s.queuedReUp = false
                    s.queuedDownX = ax
                    s.queuedDownY = ay
                }
            }

            if (!gestureInFlight) {
                pumpScheduled = true
                promoteImmediate = true
            }
        }

        gestureHandler.removeCallbacks(scrollIdleReleaseRunnable)
        gestureHandler.postDelayed(scrollIdleReleaseRunnable, SCROLL_IDLE_RELEASE_MS)
        scheduleOrPromotePump(promoteImmediate, -1L)
        return true
    }

    private fun scheduleOrPromotePump(promoteImmediate: Boolean, scheduleDelayMs: Long) {
        if (promoteImmediate) {
            gestureHandler.removeCallbacks(pumpRunnable)
            if (Looper.myLooper() == gestureThread.looper) {
                synchronized(lock) { pumpScheduled = false }
                pumpNextSlice()
            } else {
                gestureHandler.postAtFrontOfQueue(pumpRunnable)
            }
        } else if (scheduleDelayMs >= 0L) {
            if (scheduleDelayMs == 0L) {
                gestureHandler.postAtFrontOfQueue(pumpRunnable)
            } else {
                gestureHandler.postDelayed(pumpRunnable, scheduleDelayMs)
            }
        }
    }

    fun performGlobalNav(action: GlobalNavAction): Boolean {
        val sysAction = when (action) {
            GlobalNavAction.BACK -> AccessibilityService.GLOBAL_ACTION_BACK
            GlobalNavAction.HOME -> AccessibilityService.GLOBAL_ACTION_HOME
            GlobalNavAction.RECENTS -> AccessibilityService.GLOBAL_ACTION_RECENTS
            GlobalNavAction.NOTIFICATIONS -> AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS
            GlobalNavAction.LOCK_SCREEN -> {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                    AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN
                } else {
                    return false
                }
            }
        }
        // Global actions interrupt Android's active gesture pipeline; reset local slots without
        // posting a racing async continueStroke that could fire after performGlobalAction.
        releaseAllPointers(dispatchClosingGesture = false)
        return runCatching { service.performGlobalAction(sysAction) }.getOrDefault(false)
    }

    fun releaseAllPointers(dispatchClosingGesture: Boolean = true) {
        gestureHandler.removeCallbacks(pumpRunnable)
        gestureHandler.removeCallbacks(scrollIdleReleaseRunnable)
        gestureHandler.removeCallbacks(safetyResetRunnable)
        var closingGesture: GestureDescription? = null
        val myEpoch: Long
        synchronized(lock) {
            myEpoch = ++gestureEpoch
            closingGesture = if (dispatchClosingGesture) collectClosingStrokesLocked() else null
            if (closingGesture != null) {
                lastClosingGestureEndMs = SystemClock.uptimeMillis() + FINAL_SLICE_MS
            }
            pumpScheduled = false
            gestureInFlight = false
            lastScrollEventUptimeMs = 0L
            scrollCarryDx = 0f
            scrollCarryDy = 0f
            for (s in slots) {
                s.clearAll()
            }
        }
        val gestureToDispatch = closingGesture
        if (gestureToDispatch != null) {
            gestureHandler.post {
                synchronized(dispatchLock) {
                    val epochValid = synchronized(lock) { gestureEpoch == myEpoch }
                    if (epochValid) {
                        runCatching { service.dispatchGesture(gestureToDispatch, null, gestureHandler) }
                    }
                }
            }
        }
    }

    fun destroy() {
        releaseAllPointers()
        runCatching { gestureThread.quitSafely() }
    }

    private fun hasPendingWorkLocked(): Boolean {
        for (s in slots) {
            if (s.active || s.stroke != null || s.queuedReDown) return true
        }
        return false
    }

    private fun promoteQueuedDownOrResetLocked(slotIndex: Int, s: SlotState) {
        s.stroke = null
        s.waypoints.clear()
        if (slotIndex == SCROLL_SLOT) {
            val carryDx = scrollCarryDx
            val carryDy = scrollCarryDy
            scrollCarryDx = 0f
            scrollCarryDy = 0f
            if (s.queuedReDown && hypot(carryDx, carryDy) >= 2f) {
                val anchorMarginX = minOf(minScrollSwipePx + 8f, (scrollMaxX - scrollMinX) * 0.35f)
                val anchorMarginY = minOf(minScrollSwipePx + 8f, (scrollMaxY - scrollMinY) * 0.35f)
                val qx = s.queuedDownX.coerceIn(scrollMinX + anchorMarginX, scrollMaxX - anchorMarginX)
                val qy = s.queuedDownY.coerceIn(scrollMinY + anchorMarginY, scrollMaxY - anchorMarginY)
                val span = computeExtendedScrollSpan(
                    qx,
                    qy,
                    carryDx,
                    carryDy,
                    scrollMinX,
                    scrollMaxX,
                    scrollMinY,
                    scrollMaxY,
                )
                s.queuedReDown = false
                s.queuedReUp = false
                s.active = true
                s.pendingUp = false
                s.downAtMs = SystemClock.uptimeMillis()
                s.downX = span.startX
                s.downY = span.startY
                s.lastSentX = span.startX
                s.lastSentY = span.startY
                s.appendWaypoint(span.endX, span.endY)
                s.targetX = span.endX
                s.targetY = span.endY
            } else {
                s.clearAll()
            }
            return
        }
        if (s.queuedReDown) {
            val qx = s.queuedDownX
            val qy = s.queuedDownY
            val alsoUp = s.queuedReUp
            s.queuedReDown = false
            s.queuedReUp = false
            s.active = true
            s.downDispatched = false
            s.suppressedUntilUp = false
            s.downAtMs = SystemClock.uptimeMillis()
            s.downX = qx
            s.downY = qy
            s.lastSentX = qx
            s.lastSentY = qy
            s.targetX = qx
            s.targetY = qy
            s.pendingUp = alsoUp
        } else {
            s.active = false
            s.pendingUp = false
            s.downDispatched = false
            s.suppressedUntilUp = false
            s.queuedReUp = false
        }
    }

    private data class SlotPathResult(
        val path: Path,
        val totalDist: Float,
        val endX: Float,
        val endY: Float,
    )

    private data class InFlightSlotMeta(
        val slotIndex: Int,
        val wasClosing: Boolean,
        val wasContinuation: Boolean,
        val endX: Float,
        val endY: Float,
        val nextStroke: StrokeDescription,
        val downAtMs: Long,
        val downX: Float,
        val downY: Float,
    )

    private fun buildSmoothSlotPathLocked(s: SlotState): SlotPathResult {
        val startX = s.lastSentX
        val startY = s.lastSentY
        val endX = s.targetX
        val endY = s.targetY
        var prevX = startX
        var prevY = startY
        var totalDist = 0f
        val path = Path().apply {
            moveTo(startX, startY)
            while (s.waypoints.isNotEmpty()) {
                val (wx, wy) = s.waypoints.removeFirst()
                val seg = hypot(wx - prevX, wy - prevY)
                if (seg >= 0.4f) {
                    lineTo(wx, wy)
                    totalDist += seg
                    prevX = wx
                    prevY = wy
                }
            }
            val tailSeg = hypot(endX - prevX, endY - prevY)
            if (tailSeg >= 0.4f) {
                lineTo(endX, endY)
                totalDist += tailSeg
                prevX = endX
                prevY = endY
            }
            if (totalDist < 0.4f) {
                val nudgedX = nudgeInBoundsX(prevX, endX)
                val nudgedY = prevY.coerceIn(0f, lastDisplayMaxY)
                lineTo(nudgedX, nudgedY)
                prevX = nudgedX
                prevY = nudgedY
            }
        }
        return SlotPathResult(path, totalDist, prevX, prevY)
    }

    private fun applyDispatchedSliceLocked(inFlightMetas: List<InFlightSlotMeta>) {
        for (meta in inFlightMetas) {
            val s = slots[meta.slotIndex]
            s.lastSentX = meta.endX
            s.lastSentY = meta.endY
            s.downDispatched = true
            if (meta.wasClosing) {
                promoteQueuedDownOrResetLocked(meta.slotIndex, s)
            } else {
                s.stroke = meta.nextStroke
            }
        }
    }

    private fun finishRescueTapAndPump(expectedEpoch: Long, dispatched: Boolean) {
        var shouldPumpNow = false
        var delayMs = -1L
        synchronized(lock) {
            if (gestureEpoch != expectedEpoch) return
            gestureInFlight = false
            if (dispatched) {
                lastClosingGestureEndMs = SystemClock.uptimeMillis()
            }
            if (hasPendingWorkLocked()) {
                if (dispatched) {
                    val anyContinuing = slots.any { it.stroke != null }
                    if (anyContinuing) {
                        shouldPumpNow = true
                    } else if (!pumpScheduled) {
                        pumpScheduled = true
                        delayMs = INTER_GESTURE_GAP_MS
                    }
                } else if (!pumpScheduled) {
                    pumpScheduled = true
                    delayMs = DISPATCH_RETRY_DELAY_MS
                }
            }
        }
        gestureHandler.removeCallbacks(safetyResetRunnable)
        if (shouldPumpNow) {
            pumpNextSlice()
        } else if (delayMs >= 0L) {
            gestureHandler.postDelayed(pumpRunnable, delayMs)
        }
    }

    private fun dispatchTrackedRescueTap(x: Float, y: Float, expectedEpoch: Long) {
        val myEpoch: Long
        synchronized(lock) {
            if (gestureEpoch != expectedEpoch) return
            myEpoch = ++gestureEpoch
            gestureInFlight = true
            inFlightStartedMs = SystemClock.uptimeMillis()
        }
        gestureHandler.removeCallbacks(safetyResetRunnable)
        gestureHandler.postDelayed(safetyResetRunnable, SAFETY_RESET_MS)
        var skippedByEpoch = false
        val rescueDispatched = synchronized(dispatchLock) {
            val epochValid = synchronized(lock) { gestureEpoch == myEpoch }
            if (!epochValid) {
                skippedByEpoch = true
                false
            } else {
                try {
                    val sx = x.coerceIn(0f, lastDisplayMaxX)
                    val sy = y.coerceIn(0f, lastDisplayMaxY)
                    val ex = nudgeInBoundsX(sx)
                    val tapPath = Path().apply {
                        moveTo(sx, sy)
                        lineTo(ex, sy)
                    }
                    val tapGesture = GestureDescription.Builder()
                        .addStroke(StrokeDescription(tapPath, 0L, TAP_DURATION_MS, false))
                        .build()
                    service.dispatchGesture(
                        tapGesture,
                        object : AccessibilityService.GestureResultCallback() {
                            override fun onCompleted(gestureDescription: GestureDescription?) {
                                finishRescueTapAndPump(myEpoch, dispatched = true)
                            }

                            override fun onCancelled(gestureDescription: GestureDescription?) {
                                finishRescueTapAndPump(myEpoch, dispatched = true)
                            }
                        },
                        gestureHandler,
                    )
                } catch (_: Throwable) {
                    false
                }
            }
        }
        if (skippedByEpoch) return
        if (!rescueDispatched) {
            finishRescueTapAndPump(myEpoch, dispatched = false)
        }
    }

    private fun pumpNextSlice() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return

        val builder = GestureDescription.Builder()
        val inFlightMetas = ArrayList<InFlightSlotMeta>(slots.size)
        var sliceCommitted = false
        var retryEmptySlice = false
        var myEpoch = 0L

        synchronized(lock) {
            if (gestureInFlight) return
            val anyContinuing = slots.any { it.stroke != null }
            if (!anyContinuing && lastClosingGestureEndMs > 0L) {
                val remaining = INTER_GESTURE_GAP_MS - (SystemClock.uptimeMillis() - lastClosingGestureEndMs)
                if (remaining > 0L) {
                    if (!pumpScheduled) {
                        pumpScheduled = true
                        gestureHandler.postDelayed(pumpRunnable, remaining)
                    }
                    return
                }
            }
            val activeUserSlotCount = (0 until USER_TOUCH_SLOTS).count { idx ->
                val touch = slots[idx]
                touch.active || touch.stroke != null
            }
            val anyUserTouchActive = activeUserSlotCount > 0

            for (i in slots.indices) {
                val s = slots[i]
                if (!s.active && s.stroke == null) {
                    if (s.queuedReDown) {
                        promoteQueuedDownOrResetLocked(i, s)
                        if (!s.active) {
                            continue
                        }
                    } else {
                        continue
                    }
                }

                val targetX = s.targetX
                val targetY = s.targetY
                val prevStroke = s.stroke
                if (i == SCROLL_SLOT && prevStroke == null &&
                    hypot(targetX - s.lastSentX, targetY - s.lastSentY) < minScrollSwipePx
                ) {
                    s.clearAll()
                    scrollCarryDx = 0f
                    scrollCarryDy = 0f
                    continue
                }
                val wasClosing = s.pendingUp
                val pathRes: SlotPathResult
                val nextStroke: StrokeDescription
                try {
                    pathRes = buildSmoothSlotPathLocked(s)
                    nextStroke = if (wasClosing) {
                        val dur = if (prevStroke == null) {
                            if (pathRes.totalDist >= DRAG_SLOP_PX) FLICK_DURATION_MS else TAP_DURATION_MS
                        } else {
                            FINAL_SLICE_MS
                        }
                        if (prevStroke == null) {
                            StrokeDescription(pathRes.path, 0L, dur, false)
                        } else {
                            prevStroke.continueStroke(pathRes.path, 0L, dur, false)
                        }
                    } else {
                        val sliceMs = if (
                            i == SCROLL_SLOT &&
                            !anyUserTouchActive &&
                            prevStroke != null &&
                            pathRes.totalDist < 0.5f
                        ) {
                            SCROLL_HOLD_SLICE_MS
                        } else if (prevStroke != null && pathRes.totalDist < 0.5f && activeUserSlotCount <= 1) {
                            HOLD_STATIONARY_SLICE_MS
                        } else {
                            HOLD_SLICE_MS
                        }
                        if (prevStroke == null) {
                            StrokeDescription(pathRes.path, 0L, sliceMs, true)
                        } else {
                            prevStroke.continueStroke(pathRes.path, 0L, sliceMs, true)
                        }
                    }
                    builder.addStroke(nextStroke)
                } catch (_: Throwable) {
                    if (i == SCROLL_SLOT) {
                        s.clearAll()
                        scrollCarryDx = 0f
                        scrollCarryDy = 0f
                    } else {
                        s.stroke = null
                        s.waypoints.clear()
                        if (wasClosing) {
                            promoteQueuedDownOrResetLocked(i, s)
                        }
                    }
                    continue
                }
                // Do not wipe pendingUp/active/stroke before dispatchGesture confirms acceptance.
                inFlightMetas.add(
                    InFlightSlotMeta(
                        slotIndex = i,
                        wasClosing = wasClosing,
                        wasContinuation = prevStroke != null,
                        endX = pathRes.endX,
                        endY = pathRes.endY,
                        nextStroke = nextStroke,
                        downAtMs = s.downAtMs,
                        downX = s.downX,
                        downY = s.downY,
                    ),
                )
            }

            if (inFlightMetas.isEmpty()) {
                if (hasPendingWorkLocked() && !pumpScheduled) {
                    pumpScheduled = true
                    retryEmptySlice = true
                }
                return@synchronized
            }
            myEpoch = ++gestureEpoch
            gestureInFlight = true
            inFlightStartedMs = SystemClock.uptimeMillis()
        }

        if (inFlightMetas.isEmpty()) {
            if (retryEmptySlice) {
                gestureHandler.postDelayed(pumpRunnable, DISPATCH_RETRY_DELAY_MS)
            }
            return
        }

        gestureHandler.removeCallbacks(safetyResetRunnable)
        gestureHandler.postDelayed(safetyResetRunnable, SAFETY_RESET_MS)

        val callback = object : AccessibilityService.GestureResultCallback() {
                    override fun onCompleted(gestureDescription: GestureDescription?) {
                        var moreWork = false
                        var nextDelayMs = 0L
                        synchronized(lock) {
                            if (gestureEpoch != myEpoch) return
                            if (!sliceCommitted) {
                                applyDispatchedSliceLocked(inFlightMetas)
                                sliceCommitted = true
                            }
                            gestureInFlight = false
                            if (inFlightMetas.any { it.wasClosing }) {
                                lastClosingGestureEndMs = SystemClock.uptimeMillis()
                            }
                            moreWork = hasPendingWorkLocked()
                            if (moreWork) {
                                val anyContinuing = slots.any { it.stroke != null }
                                if (!anyContinuing && lastClosingGestureEndMs > 0L) {
                                    val rem = INTER_GESTURE_GAP_MS - (SystemClock.uptimeMillis() - lastClosingGestureEndMs)
                                    if (rem > 0L) {
                                        nextDelayMs = rem
                                        if (!pumpScheduled) {
                                            pumpScheduled = true
                                        } else {
                                            moreWork = false
                                        }
                                    }
                                }
                            }
                        }
                        gestureHandler.removeCallbacks(safetyResetRunnable)
                        if (moreWork) {
                            if (nextDelayMs > 0L) {
                                gestureHandler.postDelayed(pumpRunnable, nextDelayMs)
                            } else {
                                pumpNextSlice()
                            }
                        }
                    }

                    override fun onCancelled(gestureDescription: GestureDescription?) {
                        var retryActive = false
                        val now = SystemClock.uptimeMillis()
                        synchronized(lock) {
                            if (gestureEpoch != myEpoch) return
                            val wasAlreadyCommitted = sliceCommitted
                            sliceCommitted = true
                            gestureInFlight = false
                            if (inFlightMetas.any { it.wasClosing }) {
                                lastClosingGestureEndMs = now
                            }
                            for (meta in inFlightMetas) {
                                val i = meta.slotIndex
                                val s = slots[i]
                                if (i == SCROLL_SLOT) {
                                    s.clearAll()
                                    scrollCarryDx = 0f
                                    scrollCarryDy = 0f
                                    continue
                                }
                                // `onCancelled` only fires AFTER Android accepted `dispatchGesture`.
                                // Never fire a synthetic rescue tap (causes phantom double-taps when
                                // the first click triggered a UI transition) and never loop fresh
                                // `ACTION_DOWN` strokes while a finger remains held down (causes
                                // rapid-fire clicking on long-press, fb_5cac575c).
                                if (meta.wasClosing) {
                                    if (!wasAlreadyCommitted) {
                                        s.lastSentX = meta.endX
                                        s.lastSentY = meta.endY
                                        promoteQueuedDownOrResetLocked(i, s)
                                    }
                                    if (s.active || s.queuedReDown) {
                                        retryActive = true
                                    }
                                } else {
                                    s.stroke = null
                                    s.waypoints.clear()
                                    if (s.pendingUp) {
                                        promoteQueuedDownOrResetLocked(i, s)
                                        if (s.active || s.queuedReDown) {
                                            retryActive = true
                                        }
                                    } else if (s.active) {
                                        s.active = false
                                        s.downDispatched = false
                                        s.suppressedUntilUp = true
                                    }
                                }
                            }
                            if (hasPendingWorkLocked()) {
                                retryActive = true
                            }
                            if (retryActive && !pumpScheduled) {
                                pumpScheduled = true
                            } else {
                                retryActive = false
                            }
                        }
                        gestureHandler.removeCallbacks(safetyResetRunnable)
                        if (retryActive) {
                            gestureHandler.postDelayed(pumpRunnable, INTER_GESTURE_GAP_MS)
                        }
                    }
        }

        var skippedByEpoch = false
        val dispatched = synchronized(dispatchLock) {
            val epochValid = synchronized(lock) { gestureEpoch == myEpoch }
            if (!epochValid) {
                skippedByEpoch = true
                false
            } else {
                try {
                    service.dispatchGesture(builder.build(), callback, gestureHandler)
                } catch (_: Throwable) {
                    false
                }
            }
        }
        if (skippedByEpoch) {
            return
        }

        if (dispatched) {
            synchronized(lock) {
                if (gestureEpoch != myEpoch) return
                if (!sliceCommitted) {
                    applyDispatchedSliceLocked(inFlightMetas)
                    sliceCommitted = true
                }
            }
        } else {
            var rescueTap: Pair<Float, Float>? = null
            var rescueEpoch = 0L
            var shouldRetryLater = false
            var handled = false
            val now = SystemClock.uptimeMillis()
            synchronized(lock) {
                if (gestureEpoch != myEpoch || sliceCommitted) {
                    return@synchronized
                }
                sliceCommitted = true
                handled = true
                gestureInFlight = false
                for (meta in inFlightMetas) {
                    val i = meta.slotIndex
                    val s = slots[i]
                    if (i == SCROLL_SLOT) {
                        s.clearAll()
                        scrollCarryDx = 0f
                        scrollCarryDy = 0f
                        continue
                    }
                    s.stroke = null
                    s.waypoints.clear()
                    if (meta.wasClosing || s.pendingUp) {
                        val isRejectedAtomicTap = meta.wasClosing &&
                            !meta.wasContinuation &&
                            !s.downDispatched &&
                            (now - meta.downAtMs) < 320L &&
                            hypot(meta.endX - meta.downX, meta.endY - meta.downY) < DRAG_SLOP_PX
                        if (rescueTap == null && isRejectedAtomicTap) {
                            rescueTap = meta.endX to meta.endY
                        }
                        promoteQueuedDownOrResetLocked(i, s)
                    } else if (s.active) {
                        if (meta.wasContinuation || s.downDispatched) {
                            // Continuation was rejected after ACTION_DOWN already fired; suppress
                            // until UP instead of re-injecting a brand-new ACTION_DOWN loop.
                            s.active = false
                            s.downDispatched = false
                            s.suppressedUntilUp = true
                        } else {
                            // Initial slice was synchronously rejected before any MotionEvent fired.
                            s.lastSentX = s.targetX
                            s.lastSentY = s.targetY
                        }
                    }
                }
                if (rescueTap != null) {
                    rescueEpoch = ++gestureEpoch
                    gestureInFlight = true
                    inFlightStartedMs = SystemClock.uptimeMillis()
                } else if (hasPendingWorkLocked() && !pumpScheduled) {
                    pumpScheduled = true
                    shouldRetryLater = true
                }
            }
            if (!handled) {
                return
            }
            gestureHandler.removeCallbacks(safetyResetRunnable)
            val tap = rescueTap
            if (tap != null) {
                dispatchTrackedRescueTap(tap.first, tap.second, rescueEpoch)
            } else if (shouldRetryLater) {
                gestureHandler.postDelayed(pumpRunnable, DISPATCH_RETRY_DELAY_MS)
            }
        }
    }

    private fun dispatchLegacyTapFallback(phase: PointerPhase, xPx: Float, yPx: Float): Boolean {
        if (phase != PointerPhase.UP) return true
        val sx = xPx.coerceIn(1f, lastDisplayMaxX)
        val sy = yPx.coerceIn(1f, lastDisplayMaxY)
        val ex = nudgeInBoundsX(sx)
        val path = Path().apply {
            moveTo(sx, sy)
            lineTo(ex, sy)
        }
        val stroke = StrokeDescription(path, 0L, TAP_DURATION_MS)
        val gesture = GestureDescription.Builder().addStroke(stroke).build()
        return runCatching { service.dispatchGesture(gesture, null, gestureHandler) }.getOrDefault(false)
    }

    companion object {
        private const val MAX_SLOTS = 10
        private const val USER_TOUCH_SLOTS = 9
        private const val SCROLL_SLOT = 9
        private const val MAX_WAYPOINTS_PER_SLICE = 8
        private const val MIN_WAYPOINT_STEP_PX = 1.5f
        private const val DRAG_SLOP_PX = 10f
        private const val TAP_COALESCE_MS = 110L
        private const val TAP_DURATION_MS = 44L
        private const val FLICK_DURATION_MS = 85L
        private const val HOLD_SLICE_MS = 32L
        private const val HOLD_STATIONARY_SLICE_MS = 100L
        private const val SCROLL_HOLD_SLICE_MS = 40L
        private const val FINAL_SLICE_MS = 24L
        private const val INTER_GESTURE_GAP_MS = 18L
        private const val SCROLL_IDLE_RELEASE_MS = 90L
        private const val DISPATCH_RETRY_DELAY_MS = 16L
        private const val SAFETY_RESET_MS = 650L
    }
}
