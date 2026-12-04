package com.ayangweb.eco_paste

import android.content.Context
import android.graphics.Color
import android.graphics.Rect
import android.graphics.Typeface
import android.os.Handler
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.recyclerview.widget.DiffUtil
import androidx.recyclerview.widget.ListAdapter
import androidx.recyclerview.widget.RecyclerView
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.Future
import java.util.concurrent.ThreadPoolExecutor

/** Manages the paginated cloud clipboard records list and fullscreen image preview modal. */
internal class OverlayCloudRecordsController(
    private val context: Context,
    private val style: OverlayPanelStyle,
    private val imageLoader: OverlayImageLoader,
    private val mainHandler: Handler,
    private val queryExecutor: ThreadPoolExecutor,
    private val displayBounds: () -> Rect,
    private val getPanelRoot: () -> FrameLayout?,
    private val onVisibilityChanged: (showing: Boolean) -> Unit,
) {
    companion object {
        private const val CLOUD_RECORD_PAGE_SIZE = 30
    }

    private var showingCloudRecords = false
    private var cloudRecords = emptyList<CloudRecord>()
    private var cloudNextBeforeCursor: Long? = null
    private var cloudLoadGeneration = 0
    private var cloudLoadFuture: Future<*>? = null
    private var cloudRecordsScroller: RecyclerView? = null
    private var cloudRecordsAdapter: CloudRecordsAdapter? = null
    private var cloudImagePreview: View? = null

    fun isShowingCloudRecords(): Boolean = showingCloudRecords

    fun hasImagePreview(): Boolean = cloudImagePreview != null

    fun resetForShow() {
        showingCloudRecords = false
        cloudRecords = emptyList()
        cloudNextBeforeCursor = null
    }

    fun createCloudRecordsScroller(): RecyclerView {
        val adapter = CloudRecordsAdapter()
        val scroller = createOverlayRowsScroller(context, style, adapter).apply {
            visibility = View.GONE
        }
        cloudRecordsAdapter = adapter
        cloudRecordsScroller = scroller
        return scroller
    }

    fun requestCloudRecords(append: Boolean = false) {
        if (getPanelRoot() == null) return
        if (append && cloudNextBeforeCursor == null) return
        showingCloudRecords = true
        onVisibilityChanged(true)
        cloudRecordsScroller?.visibility = View.VISIBLE
        if (!append) {
            cloudRecords = emptyList()
            cloudNextBeforeCursor = null
            cloudRecordsAdapter?.submitList(
                listOf(PanelRow("loading", status = R.string.overlay_panel_loading)),
            )
        }
        val generation = ++cloudLoadGeneration
        cloudLoadFuture?.cancel(false)
        cloudLoadFuture = queryExecutor.submit {
            val json = try {
                EcoPasteBridge.loadOverlayCloudRecordsJson(
                    if (append) cloudNextBeforeCursor ?: -1L else -1L,
                    CLOUD_RECORD_PAGE_SIZE,
                )
            } catch (error: Throwable) {
                Log.e(
                    OVERLAY_PANEL_TAG,
                    "load overlay cloud records failed: ${error.message}",
                    error,
                )
                JSONObject().put("error", error.message.orEmpty()).toString()
            }
            mainHandler.post {
                if (
                    getPanelRoot() == null ||
                    !showingCloudRecords ||
                    generation != cloudLoadGeneration
                ) return@post
                renderCloudRecords(json, append)
            }
        }
    }

    fun closeCloudRecords() {
        showingCloudRecords = false
        cloudLoadGeneration += 1
        cloudLoadFuture?.cancel(false)
        cloudRecordsScroller?.visibility = View.GONE
        onVisibilityChanged(false)
    }

    fun closeCloudImagePreview() {
        val preview = cloudImagePreview ?: return
        imageLoader.invalidateImageViews(preview)
        (preview.parent as? FrameLayout)?.removeView(preview)
        cloudImagePreview = null
    }

    fun resetState() {
        cloudLoadGeneration += 1
        cloudLoadFuture?.cancel(false)
        cloudLoadFuture = null
        cloudRecordsScroller?.adapter = null
        cloudRecordsScroller = null
        cloudRecordsAdapter = null
        cloudImagePreview = null
    }

    private fun renderCloudRecords(json: String, append: Boolean) {
        val adapter = cloudRecordsAdapter ?: return
        val rows = mutableListOf(PanelRow("header", action = 1))
        val root = try {
            JSONObject(json)
        } catch (error: Exception) {
            JSONObject().put("error", error.message.orEmpty())
        }
        val error = root.optString("error")
        if (error.isNotBlank()) {
            rows.add(PanelRow("error", text = error, error = true))
            adapter.submitList(rows)
            return
        }
        val values = root.optJSONArray("records") ?: JSONArray()
        val pageRecords = buildList {
            for (index in 0 until values.length()) {
                val value = values.optJSONObject(index) ?: continue
                add(parseCloudRecord(value))
            }
        }
        cloudRecords = if (append) cloudRecords + pageRecords else pageRecords
        cloudNextBeforeCursor = if (root.isNull("nextBeforeCursor")) {
            null
        } else {
            root.optLong("nextBeforeCursor")
        }
        if (cloudRecords.isEmpty()) {
            rows.add(PanelRow("empty", text = "云端暂无剪贴板记录"))
        } else {
            cloudRecords.forEach { record ->
                rows.add(PanelRow("record:${record.eventId}", record = record))
            }
            if (cloudNextBeforeCursor != null) rows.add(PanelRow("more", action = 2))
        }
        adapter.submitList(rows)
    }

    private fun createCloudRecordCard(record: CloudRecord): View {
        return LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(style.dp(12), style.dp(10), style.dp(12), style.dp(10))
            background = style.roundedBackground(style.cardColor(), style.dp(12).toFloat())
            addView(TextView(context).apply {
                text = buildString {
                    append(record.deviceName)
                    if (record.isSensitive) append("  ·  敏感")
                }
                textSize = 13f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(style.primaryTextColor())
            })
            addView(TextView(context).apply {
                text = buildString {
                    append(record.createdAt)
                    if (record.fileCount > 0) append(" · ${record.fileCount} 个文件")
                    if (record.totalSize > 0) append(" · ${formatBytes(record.totalSize)}")
                }
                textSize = 10f
                setTextColor(style.tertiaryTextColor())
                setPadding(0, style.dp(3), 0, style.dp(6))
            })
            if (record.kind == "image" && record.imagePath.isNotBlank()) {
                val imageView = ImageView(context).apply {
                    adjustViewBounds = true
                    maxHeight = style.dp(220)
                    minimumHeight = style.dp(46)
                    scaleType = ImageView.ScaleType.CENTER_INSIDE
                    contentDescription = record.preview.ifBlank { "云端图片" }
                    setOnClickListener { showCloudImagePreview(record.imagePath) }
                }
                addView(
                    imageView,
                    LinearLayout.LayoutParams(
                        LinearLayout.LayoutParams.MATCH_PARENT,
                        LinearLayout.LayoutParams.WRAP_CONTENT,
                    ),
                )
                imageLoader.loadPanelImage(
                    imageView,
                    null,
                    record.imagePath,
                    style.dp(640),
                    style.dp(640),
                )
            }

            addView(TextView(context).apply {
                text = record.preview.ifBlank {
                    when (record.kind) {
                        "image" -> "图片"
                        "files" -> "文件"
                        else -> "空文本"
                    }
                }
                textSize = 13f
                setTextColor(style.primaryTextColor())
            })
        }.also {
            it.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT,
            ).apply {
                bottomMargin = style.dp(8)
            }
        }
    }

    /** 在当前悬浮面板内展示图片大图，避免跳转 Activity 或退出当前层级。 */
    private fun showCloudImagePreview(path: String) {
        val root = getPanelRoot() ?: return
        closeCloudImagePreview()
        val imageView = ImageView(context).apply {
            scaleType = ImageView.ScaleType.FIT_CENTER
            contentDescription = "关闭云端图片预览"
        }
        val preview = FrameLayout(context).apply {
            isClickable = true
            setBackgroundColor(Color.argb(235, 0, 0, 0))
            setOnClickListener { closeCloudImagePreview() }
            addView(
                imageView,
                FrameLayout.LayoutParams(
                    FrameLayout.LayoutParams.MATCH_PARENT,
                    FrameLayout.LayoutParams.MATCH_PARENT,
                ),
            )
        }
        root.addView(
            preview,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
            ),
        )
        cloudImagePreview = preview
        val dimension = displayBounds().width().coerceAtLeast(style.dp(1080))
        imageLoader.loadPanelImage(imageView, null, path, dimension, dimension)
    }

    /** 按记录身份比较新旧内容；追加云端分页时保留现有卡片与图片。 */
    private inner class CloudRecordsAdapter : ListAdapter<PanelRow, PanelRowHolder>(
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
            imageLoader.invalidateImageViews(holder.container)
            holder.container.removeAllViews()
            val view = when {
                row.record != null -> createCloudRecordCard(row.record)
                row.status != null -> style.statusText(row.status)
                row.action == 1 -> TextView(context).apply {
                    text = "‹  云端剪贴板记录"
                    textSize = 14f
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(style.primaryTextColor())
                    setPadding(style.dp(4), style.dp(6), style.dp(4), style.dp(12))
                    setOnClickListener { closeCloudRecords() }
                }
                row.action == 2 -> TextView(context).apply {
                    text = "加载更多"
                    textSize = 12f
                    gravity = Gravity.CENTER
                    typeface = Typeface.DEFAULT_BOLD
                    setTextColor(Color.rgb(0, 122, 255))
                    setPadding(style.dp(12), style.dp(10), style.dp(12), style.dp(10))
                    setOnClickListener { requestCloudRecords(append = true) }
                }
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
