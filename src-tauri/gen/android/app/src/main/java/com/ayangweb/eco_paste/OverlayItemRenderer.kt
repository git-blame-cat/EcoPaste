package com.ayangweb.eco_paste

import android.content.Context
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.Rect
import android.graphics.Typeface
import android.os.Handler
import android.util.Log
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.animation.AlphaAnimation
import android.view.animation.Animation
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.recyclerview.widget.DiffUtil
import androidx.recyclerview.widget.ListAdapter
import androidx.recyclerview.widget.RecyclerView
import androidx.viewpager2.widget.ViewPager2
import org.json.JSONObject
import java.util.concurrent.Future
import java.util.concurrent.ThreadPoolExecutor
import kotlin.math.abs

/** Renders filter chips, paged clipboard item lists, item cards, and item sync/paste actions. */
internal class OverlayItemRenderer(
    private val context: Context,
    private val style: OverlayPanelStyle,
    private val imageLoader: OverlayImageLoader,
    private val mainHandler: Handler,
    private val queryExecutor: ThreadPoolExecutor,
    private val actionExecutor: ThreadPoolExecutor,
    private val displayBounds: () -> Rect,
    private val isPanelActive: () -> Boolean,
    private val isShowingCloudRecords: () -> Boolean,
    private val isSearchMode: () -> Boolean,
    private val onHidePanel: () -> Unit,
    private val onSyncStatusChanged: () -> Unit,
) {
    companion object {
        private const val ITEM_LIMIT = 50
    }

    private var loadGeneration = 0
    private var activeFilter = ItemFilter.ALL
    private var loadedItems = emptyList<OverlayItem>()
    private var itemsLoading = false
    private var loadedKeyword = ""
    private var requestedKeyword = ""
    private var itemLoadFuture: Future<*>? = null
    private var filterContainer: LinearLayout? = null
    private var filterScrollView: HorizontalScrollView? = null
    private var itemPager: ViewPager2? = null
    private var itemPagerAdapter: OverlayItemPagerAdapter? = null

    fun resetForShow() {
        activeFilter = ItemFilter.ALL
        loadedItems = emptyList()
    }

    fun bumpLoadGeneration() {
        loadGeneration += 1
    }

    fun createFilterStrip(): HorizontalScrollView {
        val filters = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(style.dp(12), style.dp(2), style.dp(12), style.dp(6))
        }
        filterContainer = filters
        val scroller = HorizontalScrollView(context).apply {
            isHorizontalScrollBarEnabled = false
            clipToPadding = false
            addView(
                filters,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.WRAP_CONTENT,
                    FrameLayout.LayoutParams.WRAP_CONTENT,
                ),
            )
        }
        filterScrollView = scroller
        renderFilters()
        return scroller
    }

    fun createItemPager(): ViewPager2 {
        val pagerAdapter = OverlayItemPagerAdapter()
        val pager = ViewPager2(context).apply {
            adapter = pagerAdapter
            offscreenPageLimit = 1
            orientation = ViewPager2.ORIENTATION_HORIZONTAL
            setPageTransformer { page, position ->
                val progress = 1f - abs(position).coerceIn(0f, 1f)
                page.alpha = 0.72f + progress * 0.28f
                page.scaleY = 0.97f + progress * 0.03f
            }
            registerOnPageChangeCallback(object : ViewPager2.OnPageChangeCallback() {
                override fun onPageSelected(position: Int) {
                    val selected = ItemFilter.entries.getOrNull(position) ?: return
                    if (activeFilter == selected) return

                    activeFilter = selected
                    renderFilters()
                }
            })
        }
        pager.setCurrentItem(activeFilter.ordinal, false)
        itemPager = pager
        itemPagerAdapter = pagerAdapter
        return pager
    }

    fun setVisible(visible: Boolean) {
        val visibility = if (visible) View.VISIBLE else View.GONE
        filterScrollView?.visibility = visibility
        itemPager?.visibility = visibility
    }

    fun requestItems(keyword: String) {
        requestedKeyword = keyword.trim()
        val generation = ++loadGeneration
        itemsLoading = true
        renderItems()
        itemLoadFuture?.cancel(false)
        itemLoadFuture = queryExecutor.submit {
            val json = try {
                EcoPasteBridge.loadOverlayItemsJson(keyword.trim(), ITEM_LIMIT)
            } catch (error: Throwable) {
                Log.e(OVERLAY_PANEL_TAG, "load overlay items failed: ${error.message}", error)
                "[]"
            }
            mainHandler.post {
                if (generation == loadGeneration && isPanelActive()) {
                    loadedItems = parseOverlayItems(json)
                    loadedKeyword = requestedKeyword
                    itemsLoading = false
                    renderItems()
                }
            }
        }
    }

    fun renderItems() {
        if (isShowingCloudRecords()) return
        itemPagerAdapter?.notifyDataSetChanged()
    }

    fun resetState() {
        loadGeneration += 1
        loadedKeyword = ""
        requestedKeyword = ""
        itemLoadFuture?.cancel(false)
        itemLoadFuture = null
        itemPager?.adapter = null
        itemPager = null
        itemPagerAdapter = null
        filterContainer = null
        filterScrollView = null
        itemsLoading = false
        loadedItems = emptyList()
    }

    private fun renderFilters() {
        val container = filterContainer ?: return
        container.removeAllViews()
        val filters = listOf(
            ItemFilter.ALL to "◷  全部",
            ItemFilter.FAVORITE to "★  收藏",
            ItemFilter.TEXT to "T  文本",
            ItemFilter.IMAGE to "▧  图片",
            ItemFilter.FILES to "▰  文件",
        )
        filters.forEach { (filter, label) ->
            container.addView(createFilterChip(filter, label))
        }
        val scroller = filterScrollView ?: return
        scroller.post {
            if (filterScrollView !== scroller) return@post

            val selected = container.getChildAt(activeFilter.ordinal) ?: return@post
            val target = (selected.left - style.dp(12)).coerceAtLeast(0)
            scroller.smoothScrollTo(target, 0)
        }
    }

    private fun createFilterChip(filter: ItemFilter, label: String): TextView {
        val selected = activeFilter == filter
        return TextView(context).apply {
            text = label
            textSize = 12f
            gravity = Gravity.CENTER
            typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
            setPadding(style.dp(14), 0, style.dp(14), 0)
            setTextColor(if (selected) Color.WHITE else style.secondaryTextColor())
            background = style.roundedBackground(
                if (selected) Color.rgb(0, 122, 255) else style.cardColor(),
                style.dp(18).toFloat(),
            )
            setOnClickListener {
                if (activeFilter == filter) return@setOnClickListener
                itemPager?.setCurrentItem(filter.ordinal, true)
            }
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                style.dp(32),
            ).apply {
                marginEnd = style.dp(6)
            }
        }
    }

    private fun itemRows(filter: ItemFilter): List<PanelRow> {
        if (itemsLoading && (loadedItems.isEmpty() || loadedKeyword != requestedKeyword)) {
            return listOf(PanelRow("loading", status = R.string.overlay_panel_loading))
        }
        val rows = loadedItems.filter { item ->
            when (filter) {
                ItemFilter.ALL -> true
                ItemFilter.FAVORITE -> item.isFavorite
                ItemFilter.TEXT -> item.kind == "text"
                ItemFilter.IMAGE -> item.kind == "image"
                ItemFilter.FILES -> item.kind == "files"
            }
        }.map { item -> PanelRow("item:${item.id}", item = item) }
        return rows.ifEmpty { listOf(PanelRow("empty", status = R.string.overlay_panel_empty)) }
    }

    private fun createItemCard(item: OverlayItem): View {
        return LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            clipToOutline = true
            background = style.roundedBackground(style.cardColor(), style.dp(16).toFloat())
            elevation = style.dp(2).toFloat()

            addView(createCardHeader(item))
            addView(
                createCardBody(item),
                LinearLayout.LayoutParams(
                    LinearLayout.LayoutParams.MATCH_PARENT,
                    0,
                    1f,
                ),
            )
            addView(createCardFooter(item))

            setOnClickListener { pasteItem(item.id) }
            setOnTouchListener { view, event ->
                when (event.actionMasked) {
                    MotionEvent.ACTION_DOWN -> view.alpha = 0.82f
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> view.alpha = 1f
                }
                false
            }
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                style.dp(118),
            ).apply {
                bottomMargin = style.dp(8)
            }
        }
    }

    /** 图片条目完整展示采样原图；路径缺失或解码失败时保留文字摘要。 */
    private fun createCardBody(item: OverlayItem): View {
        val fallback = TextView(context).apply {
            text = item.preview
            textSize = 15f
            maxLines = 4
            setTextColor(style.primaryTextColor())
            setPadding(style.dp(12), style.dp(10), style.dp(12), style.dp(6))
        }
        if (item.kind != "image" || item.imagePath.isBlank()) return fallback

        return FrameLayout(context).apply {
            addView(
                fallback,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.MATCH_PARENT,
                ),
            )
            val imageView = ImageView(context).apply {
                visibility = View.INVISIBLE
                scaleType = ImageView.ScaleType.FIT_CENTER
                setPadding(style.dp(8), style.dp(4), style.dp(8), style.dp(4))
                contentDescription = item.preview
                tag = item.imagePath
            }
            addView(
                imageView,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.MATCH_PARENT,
                ),
            )
            loadCardImage(imageView, fallback, item.imagePath)
        }
    }

    private fun loadCardImage(imageView: ImageView, fallback: TextView, path: String) {
        val width = (displayBounds().width() - style.dp(40)).coerceAtLeast(style.dp(120))
        imageLoader.loadPanelImage(imageView, fallback, path, width, style.dp(46))
    }

    private fun createCardHeader(item: OverlayItem): View {
        return LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            orientation = LinearLayout.HORIZONTAL
            setPadding(style.dp(14), 0, style.dp(10), 0)
            background = style.headerBackground(item)

            addView(LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER_VERTICAL
                addView(TextView(context).apply {
                    text = buildString {
                        append(item.tag)
                        if (item.isPinned) append("  · 置顶")
                        if (item.isFavorite) append("  ★")
                    }
                    textSize = 12f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.WHITE)
                })
                addView(TextView(context).apply {
                    text = item.displayCreatedAt
                    textSize = 10f
                    setTextColor(Color.argb(220, 255, 255, 255))
                })
            }, LinearLayout.LayoutParams(0, style.dp(36), 1f))

            val iconView = FrameLayout(context).apply {
                val fallback = TextView(context).apply {
                    text = item.sourceAppName.trim().firstOrNull()?.uppercaseChar()?.toString() ?: "E"
                    textSize = 16f
                    gravity = Gravity.CENTER
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.WHITE)
                    background = style.roundedBackground(
                        Color.argb(52, 255, 255, 255),
                        style.dp(8).toFloat(),
                    )
                }
                addView(fallback, FrameLayout.LayoutParams(style.dp(28), style.dp(28)))
                if (item.sourceAppIconPath.isNotBlank()) {
                    val imageView = ImageView(context).apply {
                        scaleType = ImageView.ScaleType.FIT_CENTER
                        visibility = View.INVISIBLE
                    }
                    addView(imageView, FrameLayout.LayoutParams(style.dp(28), style.dp(28)))
                    imageLoader.loadPanelImage(
                        imageView,
                        fallback,
                        item.sourceAppIconPath,
                        style.dp(28),
                        style.dp(28),
                        icon = true,
                    )
                }
            }
            addView(iconView, LinearLayout.LayoutParams(style.dp(28), style.dp(28)))
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                style.dp(36),
            )
        }
    }

    private fun createCardFooter(item: OverlayItem): View {
        return LinearLayout(context).apply {
            gravity = Gravity.CENTER_VERTICAL
            orientation = LinearLayout.HORIZONTAL
            setPadding(style.dp(12), 0, style.dp(12), style.dp(2))
            addView(TextView(context).apply {
                text = buildString {
                    append(item.detail)
                    item.size?.let { size -> append(" · ${formatBytes(size)}") }
                }
                textSize = 11f
                maxLines = 1
                setTextColor(style.tertiaryTextColor())
            }, LinearLayout.LayoutParams(0, style.dp(28), 1f).apply {
                gravity = Gravity.CENTER_VERTICAL
            })
            addView(createItemSyncButton(item, "lan", R.drawable.ic_sync_lan))
            addView(createItemSyncButton(item, "cloud", R.drawable.ic_sync_cloud))
            addView(TextView(context).apply {
                text = "点击粘贴"
                textSize = 11f
                gravity = Gravity.CENTER_VERTICAL
                setTextColor(style.tertiaryTextColor())
            }, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                style.dp(28),
            ))
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                style.dp(28),
            )
        }
    }

    private fun createItemSyncButton(item: OverlayItem, target: String, iconRes: Int): ImageButton {
        val channel = if (target == "lan") item.sync.lan else item.sync.cloud
        val actionable = channel.action == "upload" || channel.action == "retry"
        return ImageButton(context).apply {
            setImageResource(iconRes)
            imageTintList = ColorStateList.valueOf(itemSyncStateColor(channel))
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            setPadding(style.dp(6), style.dp(6), style.dp(6), style.dp(6))
            background = null
            isEnabled = actionable
            contentDescription = itemSyncDescription(target, channel)
            setOnClickListener {
                if (actionable) synchronizeItem(item.id, target)
            }
            layoutParams = LinearLayout.LayoutParams(style.dp(28), style.dp(28))
            if (channel.activity == "syncing") {
                startAnimation(AlphaAnimation(0.45f, 1f).apply {
                    duration = 700L
                    repeatCount = Animation.INFINITE
                    repeatMode = Animation.REVERSE
                })
            }
        }
    }

    private fun synchronizeItem(itemId: String, target: String) {
        actionExecutor.submit {
            val json = try {
                EcoPasteBridge.syncOverlayItemJson(itemId, target)
            } catch (error: Throwable) {
                Log.e(OVERLAY_PANEL_TAG, "sync overlay item failed: ${error.message}", error)
                JSONObject().put("error", error.message.orEmpty()).toString()
            }
            mainHandler.post {
                val result = try {
                    JSONObject(json)
                } catch (_: Exception) {
                    JSONObject().put("error", "同步失败")
                }
                val error = result.optString("error")
                if (error.isNotBlank()) {
                    Toast.makeText(context, error, Toast.LENGTH_SHORT).show()
                    return@post
                }
                val nextSync = ItemSyncStatus(
                    lan = parseItemSyncChannel(result.optJSONObject("lan")),
                    cloud = parseItemSyncChannel(result.optJSONObject("cloud")),
                )
                loadedItems = loadedItems.map { item ->
                    if (item.id == itemId) item.copy(sync = nextSync) else item
                }
                renderItems()
                onSyncStatusChanged()
                Toast.makeText(
                    context,
                    if (target == "lan") "已开始局域网同步" else "已开始云端同步",
                    Toast.LENGTH_SHORT,
                ).show()
            }
        }
    }

    private fun itemSyncDescription(target: String, channel: ItemSyncChannel): String {
        val name = if (target == "lan") "局域网" else "云端"
        if (channel.activity == "error") {
            return "$name：${channel.lastError.ifBlank { "同步失败" }}，等待重试或点击重试"
        }
        return when (channel.activity) {
            "queued" -> "$name：等待同步"
            "confirming" -> "$name：等待确认"
            "syncing" -> "$name：同步中"
            else -> when (channel.availability) {
                "complete" -> if (target == "lan") {
                    "$name：已投递到 ${channel.deliveredTargets}/${channel.totalTargets} 台设备"
                } else {
                    "$name：文件内容已就绪"
                }
                "partial" -> "$name：部分内容已就绪（${channel.contentTargets}/${channel.totalTargets}）"
                "metadataOnly" -> if (channel.action == "upload") {
                    "$name：仅记录已同步，点击上传文件"
                } else {
                    "$name：仅记录已同步"
                }
                else -> if (channel.action == "upload") {
                    "$name：需要手动同步，点击开始"
                } else if (target == "lan") {
                    "$name：当前无在线设备，已跳过"
                } else {
                    "$name：本次未使用"
                }
            }
        }
    }

    private fun pasteItem(id: String) {
        val focusRestoreDelay = if (isSearchMode()) 180L else 0L
        onHidePanel()
        mainHandler.postDelayed({
            actionExecutor.submit {
                val success = try {
                    EcoPasteBridge.pasteOverlayItem(id)
                } catch (error: Throwable) {
                    Log.e(OVERLAY_PANEL_TAG, "paste overlay item failed: ${error.message}", error)
                    false
                }
                if (!success) {
                    mainHandler.post {
                        Toast.makeText(
                            context,
                            R.string.overlay_panel_paste_failed,
                            Toast.LENGTH_SHORT,
                        ).show()
                    }
                }
            }
        }, focusRestoreDelay)
    }

    /** 分类页面保留独立滚动状态，纵向只创建屏幕附近的卡片。 */
    private inner class OverlayItemPagerAdapter : RecyclerView.Adapter<OverlayItemPageViewHolder>() {
        override fun getItemCount(): Int = ItemFilter.entries.size

        override fun onCreateViewHolder(
            parent: ViewGroup,
            viewType: Int,
        ): OverlayItemPageViewHolder {
            val adapter = OverlayItemRowsAdapter()
            val scroller = createOverlayRowsScroller(context, style, adapter)
            scroller.layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            )
            return OverlayItemPageViewHolder(scroller, adapter)
        }

        override fun onBindViewHolder(holder: OverlayItemPageViewHolder, position: Int) {
            val rows = itemRows(ItemFilter.entries[position])
            val generation = loadGeneration
            holder.adapter.submitList(rows) {
                if (holder.boundLoadGeneration != generation) {
                    holder.scroller.scrollToPosition(0)
                    holder.boundLoadGeneration = generation
                }
            }
        }
    }

    private class OverlayItemPageViewHolder(
        val scroller: RecyclerView,
        val adapter: OverlayItemRowsAdapter,
    ) : RecyclerView.ViewHolder(scroller) {
        var boundLoadGeneration = -1
    }

    /** 按记录身份比较新旧内容；仅同步状态变化时原地刷新卡片底栏。 */
    private inner class OverlayItemRowsAdapter : ListAdapter<PanelRow, PanelRowHolder>(
        object : DiffUtil.ItemCallback<PanelRow>() {
            override fun areItemsTheSame(oldItem: PanelRow, newItem: PanelRow): Boolean =
                oldItem.key == newItem.key

            override fun areContentsTheSame(oldItem: PanelRow, newItem: PanelRow): Boolean =
                oldItem == newItem
        },
    ) {
        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): PanelRowHolder {
            return PanelRowHolder(LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = RecyclerView.LayoutParams(
                    RecyclerView.LayoutParams.MATCH_PARENT,
                    RecyclerView.LayoutParams.WRAP_CONTENT,
                )
            })
        }

        override fun onBindViewHolder(holder: PanelRowHolder, position: Int) {
            val row = getItem(position)
            if (holder.boundRow == row) return
            val previous = holder.boundRow?.item
            val card = holder.container.getChildAt(0) as? LinearLayout
            if (previous != null && row.item != null && card != null &&
                row.item.copy(sync = previous.sync) == previous) {
                card.removeViewAt(2)
                card.addView(createCardFooter(row.item))
                holder.boundRow = row
                return
            }
            imageLoader.invalidateImageViews(holder.container)
            holder.container.removeAllViews()
            val view = when {
                row.item != null -> createItemCard(row.item)
                row.status != null -> style.statusText(row.status)
                else -> style.detailText(row.text.orEmpty(), error = row.error)
            }
            holder.container.addView(view)
            holder.boundRow = row
        }

        override fun onViewRecycled(holder: PanelRowHolder) {
            imageLoader.invalidateImageViews(holder.container)
            holder.container.removeAllViews()
            holder.boundRow = null
        }
    }
}
