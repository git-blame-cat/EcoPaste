package com.ayangweb.eco_paste

import android.app.Dialog
import android.content.Context
import android.graphics.Color
import android.graphics.Rect
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import android.text.Editable
import android.text.TextWatcher
import android.util.Log
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.InputMethodManager
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import kotlin.math.roundToInt

/** 不切换 Activity 的原生剪贴板悬浮面板。 */
class EcoPasteOverlayPanel(
    private val context: Context,
    private val windowManager: WindowManager,
    private val onSessionChanged: (Long?) -> Unit,
) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val style = OverlayPanelStyle(context)
    private val queryExecutor = reclaimingFixedThreadPool(1)
    private val actionExecutor = reclaimingFixedThreadPool(2)
    private val heightPersistenceExecutor = reclaimingFixedThreadPool(1)
    private val imageLoader = OverlayImageLoader(mainHandler) { panelView != null }

    private var panelDialog: Dialog? = null
    private var panelView: View? = null
    private var outsideView: View? = null
    private var activeSessionId: Long? = null
    private var nextSessionId = 0L
    private var searchInput: EditText? = null
    private var searchMode = false
    private var searchRunnable: Runnable? = null

    private val syncDetailsRenderer: OverlaySyncDetailsRenderer = OverlaySyncDetailsRenderer(
        context = context,
        style = style,
        mainHandler = mainHandler,
        queryExecutor = queryExecutor,
        actionExecutor = actionExecutor,
        isPanelActive = { panelView != null },
        onOpenCloudRecords = { cloudRecordsController.requestCloudRecords() },
    )

    private val cloudRecordsController: OverlayCloudRecordsController = OverlayCloudRecordsController(
        context = context,
        style = style,
        imageLoader = imageLoader,
        mainHandler = mainHandler,
        queryExecutor = queryExecutor,
        displayBounds = ::displayBounds,
        getPanelRoot = { panelView as? FrameLayout },
        onVisibilityChanged = { showing ->
            itemRenderer.setVisible(!showing)
            if (!showing) itemRenderer.renderItems()
        },
    )

    private val itemRenderer: OverlayItemRenderer = OverlayItemRenderer(
        context = context,
        style = style,
        imageLoader = imageLoader,
        mainHandler = mainHandler,
        queryExecutor = queryExecutor,
        actionExecutor = actionExecutor,
        displayBounds = ::displayBounds,
        isPanelActive = { panelView != null },
        isShowingCloudRecords = { cloudRecordsController.isShowingCloudRecords() },
        isSearchMode = { searchMode },
        onHidePanel = { hide() },
        onSyncStatusChanged = { syncDetailsRenderer.requestSyncStatus() },
    )

    fun show(heightPercent: Int) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && !Settings.canDrawOverlays(context)) {
            Log.w(OVERLAY_PANEL_TAG, "overlay permission is unavailable")
            return
        }

        removeCurrentPanel()
        itemRenderer.resetForShow()
        cloudRecordsController.resetForShow()

        val bounds = displayBounds()
        val initialHeightPercent = heightPercent.coerceIn(30, 90)
        val panelHeight = (bounds.height() * initialHeightPercent / 100f).toInt()
        val outsideHeight = (bounds.height() - panelHeight).coerceAtLeast(1)
        val sessionId = ++nextSessionId
        val crossWindowBlurEnabled = OverlayWindowHelper.isCrossWindowBlurEnabled(windowManager)
        val root = GestureDismissFrameLayout(
            context,
            style,
            mainHandler,
            sessionId,
            outsideOnly = false,
            onDismiss = ::hide,
        )
        val outside = GestureDismissFrameLayout(
            context,
            style,
            mainHandler,
            sessionId,
            outsideOnly = true,
            onDismiss = ::hide,
        )
        val content = LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, 0, 0, style.dp(8))
            elevation = style.dp(18).toFloat()
        }
        root.addView(
            content,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )

        content.addView(createDragHandle(initialHeightPercent, bounds.height()))
        content.addView(createHeader())
        syncDetailsRenderer.attachSyncDetailsOverlay(root, bounds.width())

        content.addView(
            itemRenderer.createFilterStrip(),
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ),
        )

        val pager = itemRenderer.createItemPager()
        val cloudScroller = cloudRecordsController.createCloudRecordsScroller()
        content.addView(
            FrameLayout(context).apply {
                addView(
                    pager,
                    FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        FrameLayout.LayoutParams.MATCH_PARENT,
                    ),
                )
                addView(
                    cloudScroller,
                    FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        FrameLayout.LayoutParams.MATCH_PARENT,
                    ),
                )
            },
            LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f,
            ),
        )

        var outsideAdded = false
        var createdDialog: Dialog? = null
        try {
            windowManager.addView(
                outside,
                OverlayWindowHelper.createLayoutParams(outsideHeight, Gravity.TOP),
            )
            outsideAdded = true
            createdDialog = OverlayWindowHelper.createPanelDialog(
                context,
                style,
                root,
                panelHeight,
                crossWindowBlurEnabled,
            )
            panelDialog = createdDialog
            panelView = root
            outsideView = outside
            activeSessionId = sessionId
            onSessionChanged(sessionId)
            EcoPasteBridge.setSyncStatusChangedListener { syncDetailsRenderer.requestSyncStatus() }
            EcoPasteBridge.setClipboardDataChangedListener { requestVisibleItems() }
            OverlayWindowHelper.installBottomSystemInset(style, root, content)
            OverlayWindowHelper.installSystemGestureExclusion(
                style,
                outside,
                preserveBottomSystemArea = false,
            )
            OverlayWindowHelper.installSystemGestureExclusion(
                style,
                root,
                preserveBottomSystemArea = true,
            )
        } catch (error: Exception) {
            Log.e(OVERLAY_PANEL_TAG, "show overlay panel failed: ${error.message}", error)
            createdDialog?.dismiss()
            if (outsideAdded) removeViewImmediately(outside)
            clearPanelState()
            return
        }

        itemRenderer.requestItems("")
        syncDetailsRenderer.requestSyncStatus()
    }

    fun hide(sessionId: Long? = null) {
        removeCurrentPanel(sessionId)
    }

    /** Releases background workers owned by the long-lived overlay service. */
    fun destroy() {
        removeCurrentPanel()
        queryExecutor.shutdownNow()
        actionExecutor.shutdownNow()
        heightPersistenceExecutor.shutdownNow()
        imageLoader.shutdown()
    }

    /** 返回面板内上一层；返回 false 表示当前已在根层，可由服务收起面板。 */
    fun navigateBack(sessionId: Long?): Boolean {
        if (sessionId != null && activeSessionId != sessionId) return true
        if (cloudRecordsController.hasImagePreview()) {
            cloudRecordsController.closeCloudImagePreview()
            return true
        }
        if (syncDetailsRenderer.isExpanded()) {
            syncDetailsRenderer.closeSyncDetails()
            return true
        }
        if (cloudRecordsController.isShowingCloudRecords()) {
            cloudRecordsController.closeCloudRecords()
            return true
        }

        return false
    }

    /** 强制移除旧窗口，避免 View 对象存在但 Surface 已不可见时阻塞下一次唤起。 */
    private fun removeCurrentPanel(expectedSessionId: Long? = null) {
        if (expectedSessionId != null && activeSessionId != expectedSessionId) return
        itemRenderer.bumpLoadGeneration()
        val currentDialog = panelDialog
        val currentPanel = panelView
        val currentOutside = outsideView
        if (currentDialog == null && currentPanel == null && currentOutside == null) return
        hideKeyboard()
        clearPanelState()
        onSessionChanged(null)
        currentDialog?.dismiss()
        currentOutside?.let { removeViewImmediately(it) }
    }

    private fun removeViewImmediately(view: View) {
        try {
            windowManager.removeViewImmediate(view)
        } catch (error: Exception) {
            Log.w(OVERLAY_PANEL_TAG, "remove overlay panel failed: ${error.message}")
        }
    }

    private fun clearPanelState() {
        searchRunnable?.let { mainHandler.removeCallbacks(it) }
        searchRunnable = null
        searchInput = null
        searchMode = false
        EcoPasteBridge.setSyncStatusChangedListener(null)
        EcoPasteBridge.setClipboardDataChangedListener(null)
        panelDialog = null
        panelView = null
        outsideView = null
        activeSessionId = null
        itemRenderer.resetState()
        cloudRecordsController.resetState()
        syncDetailsRenderer.resetState()
        imageLoader.releaseCaches()
    }

    /** Reloads the current native view only after Rust has committed a clipboard change. */
    private fun requestVisibleItems() {
        if (panelView == null || cloudRecordsController.isShowingCloudRecords()) return
        itemRenderer.requestItems(searchInput?.text?.toString().orEmpty())
    }

    /** 上沿拖动区域：向上拉长、向下缩短，松手后把百分比写回统一设置。 */
    private fun createDragHandle(initialHeightPercent: Int, displayHeight: Int): View {
        var startRawY = 0f
        var startHeight = 0
        var currentHeightPercent = initialHeightPercent

        return FrameLayout(context).apply {
            addView(
                View(context).apply {
                    background = style.roundedBackground(
                        if (style.isDarkMode()) Color.argb(64, 255, 255, 255) else Color.argb(42, 0, 0, 0),
                        style.dp(4).toFloat(),
                    )
                },
                FrameLayout.LayoutParams(style.dp(40), style.dp(4), Gravity.CENTER),
            )
            setOnTouchListener { view, event ->
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        startRawY = event.rawY
                        startHeight = panelDialog?.window?.attributes?.height
                            ?: (displayHeight * initialHeightPercent / 100f).toInt()
                        view.parent?.requestDisallowInterceptTouchEvent(true)
                    }
                    MotionEvent.ACTION_MOVE -> {
                        val nextHeight = startHeight + (startRawY - event.rawY).roundToInt()
                        resizePanel(nextHeight, displayHeight)
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                        view.parent?.requestDisallowInterceptTouchEvent(false)
                        if (event.actionMasked == MotionEvent.ACTION_UP) {
                            val currentHeight = panelDialog?.window?.attributes?.height ?: startHeight
                            val nextPercent = (currentHeight * 100f / displayHeight)
                                .roundToInt()
                                .coerceIn(30, 90)
                            resizePanel(
                                (displayHeight * nextPercent / 100f).roundToInt(),
                                displayHeight,
                            )
                            if (currentHeightPercent != nextPercent) {
                                currentHeightPercent = nextPercent
                                persistPanelHeightPercent(nextPercent)
                            }
                        }
                    }
                }
                true
            }
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                style.dp(20),
            )
        }
    }

    /** 同步更新上下两个覆盖窗口，避免调整过程中出现不可点击的空隙。 */
    private fun resizePanel(requestedHeight: Int, displayHeight: Int) {
        val panel = panelView ?: return
        val panelWindow = panelDialog?.window ?: return
        val outside = outsideView ?: return
        val minHeight = (displayHeight * 0.3f).roundToInt()
        val maxHeight = (displayHeight * 0.9f).roundToInt()
        val panelHeight = requestedHeight.coerceIn(minHeight, maxHeight)
        val outsideHeight = (displayHeight - panelHeight).coerceAtLeast(1)

        try {
            val outsideParams = outside.layoutParams as WindowManager.LayoutParams
            outsideParams.height = outsideHeight
            windowManager.updateViewLayout(outside, outsideParams)

            val panelParams = panelWindow.attributes
            panelParams.height = panelHeight
            panelWindow.attributes = panelParams
            OverlayWindowHelper.installSystemGestureExclusion(
                style,
                outside,
                preserveBottomSystemArea = false,
            )
            OverlayWindowHelper.installSystemGestureExclusion(
                style,
                panel,
                preserveBottomSystemArea = true,
            )
        } catch (error: Exception) {
            Log.w(OVERLAY_PANEL_TAG, "resize overlay panel failed: ${error.message}")
        }
    }

    /** Rust 设置落盘成功后再更新 SharedPreferences 镜像，确保两份状态一致。 */
    private fun persistPanelHeightPercent(nextPercent: Int) {
        heightPersistenceExecutor.execute {
            val persisted = try {
                EcoPasteBridge.persistOverlayPanelHeightPercent(nextPercent)
            } catch (error: Throwable) {
                Log.e(OVERLAY_PANEL_TAG, "persist overlay panel height failed: ${error.message}", error)
                false
            }
            if (persisted) {
                EcoPasteBridge.rememberGesturePopupHeightPercent(context, nextPercent)
            }
        }
    }

    private fun createHeader(): View {
        return LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            orientation = LinearLayout.HORIZONTAL
            setPadding(style.dp(12), 0, style.dp(12), style.dp(8))

            addView(
                EditText(context).apply {
                    hint = "⌕  搜索剪贴板历史..."
                    textSize = 14f
                    maxLines = 1
                    isSingleLine = true
                    isFocusable = false
                    isFocusableInTouchMode = false
                    isCursorVisible = false
                    setPadding(style.dp(12), 0, style.dp(12), 0)
                    setTextColor(style.primaryTextColor())
                    setHintTextColor(style.tertiaryTextColor())
                    background = style.roundedBackground(style.cardColor(), style.dp(12).toFloat())
                    searchInput = this
                    setOnClickListener { enterSearchMode(this) }
                    addTextChangedListener(object : TextWatcher {
                        override fun beforeTextChanged(
                            value: CharSequence?,
                            start: Int,
                            count: Int,
                            after: Int,
                        ) = Unit

                        override fun onTextChanged(
                            value: CharSequence?,
                            start: Int,
                            before: Int,
                            count: Int,
                        ) {
                            if (!searchMode) return
                            searchRunnable?.let { mainHandler.removeCallbacks(it) }
                            val runnable = Runnable {
                                itemRenderer.requestItems(value?.toString().orEmpty())
                            }
                            searchRunnable = runnable
                            mainHandler.postDelayed(runnable, 220L)
                        }

                        override fun afterTextChanged(value: Editable?) = Unit
                    })
                },
                LinearLayout.LayoutParams(0, style.dp(36), 1f),
            )

            addView(
                syncDetailsRenderer.createTopSyncButton("lan", R.drawable.ic_sync_lan),
                LinearLayout.LayoutParams(style.dp(36), style.dp(36)).apply {
                    marginStart = style.dp(8)
                },
            )

            addView(
                syncDetailsRenderer.createTopSyncButton("cloud", R.drawable.ic_sync_cloud),
                LinearLayout.LayoutParams(style.dp(36), style.dp(36)).apply {
                    marginStart = style.dp(4)
                },
            )
        }
    }

    private fun enterSearchMode(input: EditText) {
        if (searchMode) return
        syncDetailsRenderer.closeSyncDetails()
        val current = panelView ?: return
        val currentWindow = panelDialog?.window ?: return
        searchMode = true
        input.isFocusable = true
        input.isFocusableInTouchMode = true
        input.isCursorVisible = true
        mainHandler.post {
            if (
                !searchMode ||
                panelView !== current ||
                panelDialog?.window !== currentWindow
            ) return@post
            val params = currentWindow.attributes
            params.flags = params.flags and WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE.inv()
            params.softInputMode = OverlayWindowHelper.searchSoftInputMode()
            try {
                currentWindow.attributes = params
            } catch (error: Exception) {
                searchMode = false
                input.isFocusable = false
                input.isFocusableInTouchMode = false
                input.isCursorVisible = false
                Log.w(OVERLAY_PANEL_TAG, "enable overlay search focus failed: ${error.message}")
                return@post
            }

            input.requestFocus()
            awaitSearchWindowFocus(input, 0)
        }
    }

    /** 等悬浮窗真正取得输入焦点后再请求输入法，首次点击即可完成。 */
    private fun awaitSearchWindowFocus(input: EditText, attempt: Int) {
        if (!searchMode || panelView == null) return
        if (input.hasWindowFocus()) {
            showSearchKeyboard(input)
            return
        }
        if (attempt >= 12) {
            Log.w(OVERLAY_PANEL_TAG, "overlay search window did not obtain focus")
            return
        }
        input.postDelayed({ awaitSearchWindowFocus(input, attempt + 1) }, 40L)
    }

    private fun showSearchKeyboard(input: EditText) {
        if (!searchMode || panelView == null) return
        input.requestFocus()
        input.post {
            val keyboard = context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
            keyboard?.showSoftInput(input, InputMethodManager.SHOW_IMPLICIT)
        }
    }

    private fun hideKeyboard() {
        val input = searchInput ?: return
        val keyboard = context.getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
        keyboard?.hideSoftInputFromWindow(input.windowToken, 0)
        input.clearFocus()
    }

    private fun displayBounds(): Rect = OverlayWindowHelper.displayBounds(context, windowManager)
}
