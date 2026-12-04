package com.ayangweb.eco_paste

import android.app.Dialog
import android.content.Context
import android.graphics.PixelFormat
import android.graphics.Rect
import android.os.Build
import android.os.Handler
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import android.widget.FrameLayout
import kotlin.math.abs

/** Overlay window layout, dialog setup, gesture exclusion, and edge-dismiss helpers. */
internal object OverlayWindowHelper {
    fun createLayoutParams(height: Int, gravityValue: Int): WindowManager.LayoutParams {
        val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
        } else {
            @Suppress("DEPRECATION")
            WindowManager.LayoutParams.TYPE_PHONE
        }
        val flags = WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
            WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
            WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
        return WindowManager.LayoutParams(
            WindowManager.LayoutParams.MATCH_PARENT,
            height,
            type,
            flags,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = gravityValue
            windowAnimations = 0
            softInputMode = WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                fitInsetsTypes = 0
                fitInsetsSides = 0
            }
        }
    }

    /** 使用独立 Window 把系统背景模糊严格限制在底部抽屉及其圆角范围内。 */
    fun createPanelDialog(
        context: Context,
        style: OverlayPanelStyle,
        root: View,
        height: Int,
        crossWindowBlurEnabled: Boolean,
    ): Dialog {
        val dialog = Dialog(context, R.style.Theme_eco_paste_Overlay).apply {
            setCancelable(false)
            setContentView(root)
        }
        val window = requireNotNull(dialog.window) { "overlay dialog window is unavailable" }
        val type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
        } else {
            @Suppress("DEPRECATION")
            WindowManager.LayoutParams.TYPE_PHONE
        }
        window.setType(type)
        window.setGravity(Gravity.BOTTOM)
        window.setBackgroundDrawable(style.panelBackground(crossWindowBlurEnabled))
        window.clearFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
        window.addFlags(
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
        )
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
        window.attributes = window.attributes.apply {
            width = WindowManager.LayoutParams.MATCH_PARENT
            this.height = height
            gravity = Gravity.BOTTOM
            format = PixelFormat.TRANSLUCENT
            windowAnimations = 0
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                fitInsetsTypes = 0
                fitInsetsSides = 0
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && crossWindowBlurEnabled) {
            window.setBackgroundBlurRadius(style.dp(24))
        }

        try {
            dialog.show()
            window.setLayout(WindowManager.LayoutParams.MATCH_PARENT, height)
        } catch (error: Exception) {
            dialog.dismiss()
            throw error
        }
        return dialog
    }

    fun installSystemGestureExclusion(
        style: OverlayPanelStyle,
        root: View,
        preserveBottomSystemArea: Boolean,
    ) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        root.post {
            if (root.width == 0 || root.height == 0) return@post
            val edgeWidth = style.dp(28)
            val systemGestureHeight = mandatorySystemGestureBottomInset(style, root.rootWindowInsets)
            val exclusionBottom = if (preserveBottomSystemArea) {
                (root.height - systemGestureHeight).coerceAtLeast(0)
            } else {
                root.height
            }
            if (exclusionBottom == 0) return@post
            root.systemGestureExclusionRects = listOf(
                Rect(0, 0, edgeWidth, exclusionBottom),
                Rect(root.width - edgeWidth, 0, root.width, exclusionBottom),
            )
        }
    }

    private fun mandatorySystemGestureBottomInset(
        style: OverlayPanelStyle,
        insets: WindowInsets?,
    ): Int {
        if (insets == null) return style.dp(48)
        val bottom = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            insets.getInsets(WindowInsets.Type.mandatorySystemGestures()).bottom
        } else {
            @Suppress("DEPRECATION")
            insets.mandatorySystemGestureInsets.bottom
        }
        return bottom.coerceAtLeast(style.dp(48))
    }

    fun searchSoftInputMode(): Int {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING
        }
        @Suppress("DEPRECATION")
        return WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
    }

    /** 浮窗本身延伸到屏幕底部，但内容始终避开系统导航与手势区域。 */
    fun installBottomSystemInset(style: OverlayPanelStyle, root: View, content: View) {
        root.setOnApplyWindowInsetsListener { _, insets ->
            val bottomInset = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime()).bottom
            } else {
                @Suppress("DEPRECATION")
                insets.systemWindowInsetBottom
            }
            content.setPadding(0, 0, 0, bottomInset.coerceAtLeast(style.dp(8)))
            insets
        }
        root.requestApplyInsets()
    }

    fun displayBounds(context: Context, windowManager: WindowManager): Rect {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return windowManager.currentWindowMetrics.bounds
        }
        return Rect(
            0,
            0,
            context.resources.displayMetrics.widthPixels,
            context.resources.displayMetrics.heightPixels,
        )
    }

    fun isCrossWindowBlurEnabled(windowManager: WindowManager): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return false

        return runCatching { windowManager.isCrossWindowBlurEnabled }.getOrDefault(false)
    }
}

/** Captures outside taps and side-edge horizontal swipes to dismiss the overlay session. */
internal class GestureDismissFrameLayout(
    context: Context,
    private val style: OverlayPanelStyle,
    private val mainHandler: Handler,
    private val sessionId: Long,
    private val outsideOnly: Boolean,
    private val onDismiss: (Long) -> Unit,
) : FrameLayout(context) {
    private var startX = 0f
    private var startY = 0f
    private var fromLeftEdge = false
    private var fromRightEdge = false
    private var fromHandle = false
    private var dismissRequested = false

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_OUTSIDE -> {
                requestDismiss()
                return true
            }
            MotionEvent.ACTION_DOWN -> {
                startX = event.x
                startY = event.y
                val edgeWidth = style.dp(28).toFloat()
                fromLeftEdge = startX <= edgeWidth
                fromRightEdge = startX >= width - edgeWidth
                if (outsideOnly) {
                    if (!fromLeftEdge && !fromRightEdge) {
                        requestDismiss()
                    }
                    return true
                }
                fromHandle = startY <= style.dp(28)
                dismissRequested = false
            }
            MotionEvent.ACTION_MOVE -> {
                val deltaX = event.x - startX
                val deltaY = event.y - startY
                val horizontalDismiss = !fromHandle && abs(deltaX) >= style.dp(52) &&
                    abs(deltaX) > abs(deltaY) * 1.2f &&
                    ((fromLeftEdge && deltaX > 0) || (fromRightEdge && deltaX < 0))
                if (horizontalDismiss) {
                    requestDismiss()
                    return true
                }
                if (outsideOnly) return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (outsideOnly) {
                    requestDismiss()
                    fromLeftEdge = false
                    fromRightEdge = false
                    return true
                }
                fromLeftEdge = false
                fromRightEdge = false
                fromHandle = false
            }
        }
        return super.dispatchTouchEvent(event)
    }

    private fun requestDismiss() {
        if (dismissRequested) return
        dismissRequested = true
        mainHandler.post { onDismiss(sessionId) }
    }
}
