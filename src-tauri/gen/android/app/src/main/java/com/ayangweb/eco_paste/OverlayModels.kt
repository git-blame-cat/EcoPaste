package com.ayangweb.eco_paste

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.Handler
import android.util.Log
import android.util.LruCache
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.text.DateFormat
import java.text.SimpleDateFormat
import java.util.Locale
import java.util.TimeZone
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import kotlin.math.roundToInt

internal const val OVERLAY_PANEL_TAG = "EcoPasteOverlayPanel"

/** 固定并发数不变，但允许悬浮服务长期空闲后回收核心线程。 */
internal fun reclaimingFixedThreadPool(threadCount: Int): ThreadPoolExecutor {
    return ThreadPoolExecutor(
        threadCount,
        threadCount,
        30L,
        TimeUnit.SECONDS,
        LinkedBlockingQueue<Runnable>(),
    ).apply {
        allowCoreThreadTimeOut(true)
    }
}

internal enum class ItemFilter {
    ALL,
    FAVORITE,
    TEXT,
    IMAGE,
    FILES,
}

internal data class OverlayItem(
    val id: String,
    val kind: String,
    val tag: String,
    val preview: String,
    val detail: String,
    val size: Long?,
    val imagePath: String,
    val sourceAppName: String,
    val sourceAppIconPath: String,
    val sourceAppAccentStart: String,
    val sourceAppAccentEnd: String,
    val displayCreatedAt: String,
    val isFavorite: Boolean,
    val isPinned: Boolean,
    val sync: ItemSyncStatus,
)

internal data class ItemSyncChannel(
    val availability: String,
    val activity: String,
    val action: String,
    val deliveredTargets: Int,
    val contentTargets: Int,
    val totalTargets: Int,
    val lastError: String,
)

internal data class ItemSyncStatus(
    val lan: ItemSyncChannel,
    val cloud: ItemSyncChannel,
)

internal data class OverlayPeerStatus(
    val deviceId: String,
    val deviceName: String,
    val platform: String,
    val state: String,
    val connectedAddress: String,
    val directAddresses: List<String>,
    val transport: String,
    val lastSeenAt: String,
    val lastError: String,
)

internal data class OverlaySyncStatus(
    val lanState: String,
    val lanEnabled: Boolean,
    val cloudState: String,
    val cloudEnabled: Boolean,
    val cloudEndpointId: String,
    val cloudDirectAddresses: List<String>,
    val cloudRelayUrls: List<String>,
    val cloudConnectedAddress: String,
    val cloudTransport: String,
    val cloudServerVersion: String,
    val cloudError: String,
    val cloudLastSuccessAt: String,
    val cloudNextRetryAt: String,
    val pendingEvents: Int,
    val peers: List<OverlayPeerStatus>,
)

internal data class CloudRecord(
    val eventId: String,
    val deviceName: String,
    val kind: String,
    val preview: String,
    val imagePath: String,
    val createdAt: String,
    val fileCount: Int,
    val totalSize: Long,
    val isSensitive: Boolean,
)

internal data class PanelRow(
    val key: String,
    val item: OverlayItem? = null,
    val record: CloudRecord? = null,
    val status: Int? = null,
    val text: String? = null,
    val action: Int = 0,
    val error: Boolean = false,
)

internal class PanelRowHolder(val container: LinearLayout) : RecyclerView.ViewHolder(container) {
    var boundRow: PanelRow? = null
}

internal fun parseOverlayItems(json: String): List<OverlayItem> {
    val items = try {
        JSONArray(json)
    } catch (error: Exception) {
        Log.e(OVERLAY_PANEL_TAG, "parse overlay items failed: ${error.message}", error)
        JSONArray()
    }
    return buildList {
        for (index in 0 until items.length()) {
            val item = items.optJSONObject(index) ?: continue
            val sync = item.optJSONObject("sync") ?: JSONObject()
            add(
                OverlayItem(
                    id = item.optString("id"),
                    kind = item.optString("kind", "text"),
                    tag = item.optString("tag", "文本"),
                    preview = item.optString("preview"),
                    detail = item.optString("detail"),
                    size = item.optLong("size", -1L).takeIf { size -> size >= 0L },
                    imagePath = item.optString("imagePath"),
                    sourceAppName = item.optString("sourceAppName", "EcoPaste"),
                    sourceAppIconPath = item.optString("sourceAppIconPath"),
                    sourceAppAccentStart = item.optString("sourceAppAccentStart"),
                    sourceAppAccentEnd = item.optString("sourceAppAccentEnd"),
                    displayCreatedAt = item.optString("displayCreatedAt"),
                    isFavorite = item.optBoolean("isFavorite"),
                    isPinned = item.optBoolean("isPinned"),
                    sync = ItemSyncStatus(
                        lan = parseItemSyncChannel(sync.optJSONObject("lan")),
                        cloud = parseItemSyncChannel(sync.optJSONObject("cloud")),
                    ),
                ),
            )
        }
    }
}

internal fun parseItemSyncChannel(value: JSONObject?): ItemSyncChannel {
    return ItemSyncChannel(
        availability = value?.optString("availability", "none") ?: "none",
        activity = value?.optString("activity", "idle") ?: "idle",
        action = value?.optString("action", "none") ?: "none",
        deliveredTargets = value?.optInt("deliveredTargets") ?: 0,
        contentTargets = value?.optInt("contentTargets") ?: 0,
        totalTargets = value?.optInt("totalTargets") ?: 0,
        lastError = value?.optString("lastError").orEmpty(),
    )
}

internal fun parseOverlaySyncStatus(json: String): OverlaySyncStatus {
    val root = try {
        JSONObject(json)
    } catch (error: Exception) {
        Log.e(OVERLAY_PANEL_TAG, "parse overlay sync status failed: ${error.message}", error)
        JSONObject()
    }
    val peersJson = root.optJSONArray("peers") ?: JSONArray()
    val peers = buildList {
        for (index in 0 until peersJson.length()) {
            val peer = peersJson.optJSONObject(index) ?: continue
            val directJson = peer.optJSONArray("directAddresses") ?: JSONArray()
            val addresses = buildList {
                for (addressIndex in 0 until directJson.length()) {
                    directJson.optString(addressIndex).takeIf { it.isNotBlank() }?.let(::add)
                }
            }
            add(
                OverlayPeerStatus(
                    deviceId = peer.optString("deviceId"),
                    deviceName = peer.optString("deviceName", "EcoPaste"),
                    platform = peer.optString("platform"),
                    state = peer.optString("state", "idle"),
                    connectedAddress = optionalJsonString(peer, "connectedAddress"),
                    directAddresses = addresses,
                    transport = optionalJsonString(peer, "transport"),
                    lastSeenAt = optionalJsonString(peer, "lastSeenAt"),
                    lastError = optionalJsonString(peer, "lastError"),
                ),
            )
        }
    }
    val lan = root.optJSONObject("lan") ?: JSONObject()
    val cloud = root.optJSONObject("cloud") ?: JSONObject()
    return OverlaySyncStatus(
        lanState = lan.optString("state", "disabled"),
        lanEnabled = root.optBoolean("lanEnabled"),
        cloudState = cloud.optString("state", "disabled"),
        cloudEnabled = root.optBoolean("cloudEnabled"),
        cloudEndpointId = root.optString("cloudEndpointId"),
        cloudDirectAddresses = jsonStrings(root.optJSONArray("cloudDirectAddresses")),
        cloudRelayUrls = jsonStrings(root.optJSONArray("cloudRelayUrls")),
        cloudConnectedAddress = optionalJsonString(root, "cloudConnectedAddress"),
        cloudTransport = optionalJsonString(root, "cloudTransport"),
        cloudServerVersion = optionalJsonString(root, "cloudServerVersion"),
        cloudError = optionalJsonString(cloud, "lastError"),
        cloudLastSuccessAt = optionalJsonString(cloud, "lastSuccessAt"),
        cloudNextRetryAt = optionalJsonString(cloud, "nextRetryAt"),
        pendingEvents = root.optInt("pendingEvents"),
        peers = peers,
    )
}

internal fun parseCloudRecord(value: JSONObject): CloudRecord {
    return CloudRecord(
        eventId = value.optString("eventId"),
        deviceName = value.optString("deviceName", "EcoPaste"),
        kind = value.optString("kind", "text"),
        preview = value.optString("preview"),
        imagePath = value.optString("imagePath"),
        createdAt = value.optString("createdAt").replace('T', ' ').take(16),
        fileCount = value.optInt("fileCount"),
        totalSize = value.optLong("totalSize"),
        isSensitive = value.optBoolean("isSensitive"),
    )
}

private fun jsonStrings(values: JSONArray?): List<String> {
    val array = values ?: return emptyList()
    return buildList {
        for (index in 0 until array.length()) {
            array.optString(index).takeIf { it.isNotBlank() }?.let(::add)
        }
    }
}

private fun optionalJsonString(value: JSONObject, key: String): String {
    return value.optString(key).takeUnless { it == "null" }.orEmpty()
}

/** 按 FIT_CENTER 的实际显示边界采样，兼顾超宽图清晰度和普通图片内存占用。 */
internal fun decodeScaledBitmap(path: String, maxWidth: Int, maxHeight: Int): Bitmap? {
    val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(path, bounds)
    if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null

    val displayScale = minOf(
        maxWidth.toFloat() / bounds.outWidth,
        maxHeight.toFloat() / bounds.outHeight,
        1f,
    )
    val targetWidth = (bounds.outWidth * displayScale).roundToInt().coerceAtLeast(1)
    val targetHeight = (bounds.outHeight * displayScale).roundToInt().coerceAtLeast(1)
    var sampleSize = 1
    while (
        bounds.outWidth / (sampleSize * 2) >= targetWidth &&
        bounds.outHeight / (sampleSize * 2) >= targetHeight
    ) {
        sampleSize *= 2
    }
    return BitmapFactory.decodeFile(path, BitmapFactory.Options().apply {
        inSampleSize = sampleSize
    })
}

internal fun syncStateColor(state: String?): Int {
    return when (state) {
        "online" -> Color.rgb(82, 196, 26)
        "connecting" -> Color.rgb(22, 119, 255)
        "degraded" -> Color.rgb(250, 173, 20)
        "error" -> Color.rgb(255, 77, 79)
        else -> Color.rgb(142, 142, 147)
    }
}

internal fun itemSyncStateColor(channel: ItemSyncChannel): Int {
    return when {
        channel.activity == "error" -> Color.rgb(255, 77, 79)
        channel.activity == "syncing" || channel.activity == "confirming" ->
            Color.rgb(22, 119, 255)
        channel.availability == "complete" -> Color.rgb(82, 196, 26)
        channel.availability == "metadataOnly" || channel.availability == "partial" ->
            Color.rgb(22, 119, 255)
        channel.action == "upload" -> Color.rgb(250, 173, 20)
        else -> Color.rgb(142, 142, 147)
    }
}

internal fun syncStateLabel(state: String?): String {
    return when (state) {
        "online" -> "在线"
        "connecting" -> "连接中"
        "degraded" -> "部分异常"
        "error" -> "异常"
        "disabled" -> "未启用"
        else -> "离线"
    }
}

internal fun transportLabel(transport: String): String {
    return when (transport) {
        "direct" -> "直连"
        "relay" -> "中继"
        else -> ""
    }
}

internal fun formatSyncTimestamp(value: String): String {
    val parsed = runCatching {
        SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss", Locale.US).apply {
            timeZone = TimeZone.getTimeZone("UTC")
        }.parse(value.take(19))
    }.getOrNull() ?: return value
    return DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(parsed)
}

internal fun formatBytes(bytes: Long): String {
    if (bytes < 1024) return "$bytes B"
    val units = arrayOf("KB", "MB", "GB", "TB")
    var size = bytes.toDouble() / 1024.0
    var unit = 0
    while (size >= 1024 && unit < units.lastIndex) {
        size /= 1024
        unit += 1
    }
    return if (size >= 10) "%.0f %s".format(size, units[unit]) else "%.1f %s".format(size, units[unit])
}

internal fun createOverlayRowsScroller(
    context: Context,
    style: OverlayPanelStyle,
    rowsAdapter: RecyclerView.Adapter<*>,
): RecyclerView {
    return RecyclerView(context).apply {
        layoutManager = LinearLayoutManager(context)
        adapter = rowsAdapter
        itemAnimator = null
        isVerticalScrollBarEnabled = false
        clipToPadding = false
        setPadding(style.dp(12), style.dp(2), style.dp(12), style.dp(12))
    }
}

/** Shared color tokens, drawables, and common text views for the native overlay panel. */
internal class OverlayPanelStyle(private val context: Context) {
    fun dp(value: Int): Int = (value * context.resources.displayMetrics.density).toInt()

    fun isDarkMode(): Boolean {
        val mode = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        return mode == Configuration.UI_MODE_NIGHT_YES
    }

    /** 系统模糊不可用时提高材质不透明度，避免底层内容干扰阅读。 */
    fun panelColor(crossWindowBlurEnabled: Boolean): Int {
        val darkMode = isDarkMode()
        val alpha = if (crossWindowBlurEnabled) {
            if (darkMode) 216 else 208
        } else {
            248
        }
        return if (darkMode) {
            Color.argb(alpha, 18, 18, 18)
        } else {
            Color.argb(alpha, 242, 242, 247)
        }
    }

    fun cardColor(): Int = if (isDarkMode()) Color.rgb(38, 38, 40) else Color.WHITE

    fun subtleFillColor(): Int =
        if (isDarkMode()) Color.rgb(48, 48, 50) else Color.rgb(247, 247, 249)

    fun selectedFillColor(): Int =
        if (isDarkMode()) Color.rgb(54, 54, 57) else Color.rgb(232, 232, 237)

    fun borderColor(): Int =
        if (isDarkMode()) Color.rgb(62, 62, 66) else Color.rgb(225, 225, 230)

    fun errorFillColor(): Int =
        if (isDarkMode()) Color.rgb(62, 39, 40) else Color.rgb(255, 241, 240)

    fun primaryTextColor(): Int =
        if (isDarkMode()) Color.rgb(245, 245, 247) else Color.rgb(30, 30, 30)

    fun secondaryTextColor(): Int =
        if (isDarkMode()) Color.rgb(196, 196, 200) else Color.rgb(92, 92, 96)

    fun tertiaryTextColor(): Int = Color.rgb(142, 142, 147)

    fun panelBackground(crossWindowBlurEnabled: Boolean): GradientDrawable {
        val radius = dp(16).toFloat()
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            setColor(panelColor(crossWindowBlurEnabled))
            cornerRadii = floatArrayOf(radius, radius, radius, radius, 0f, 0f, 0f, 0f)
        }
    }

    fun roundedBackground(color: Int, radius: Float): GradientDrawable {
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            setColor(color)
            cornerRadius = radius
        }
    }

    fun borderedRoundedBackground(
        color: Int,
        strokeColor: Int,
        radius: Float,
    ): GradientDrawable {
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            setColor(color)
            setStroke(dp(1), strokeColor)
            cornerRadius = radius
        }
    }

    fun headerColor(sourceAppName: String, kind: String): Int {
        val palette = when (kind) {
            "image" -> intArrayOf(Color.rgb(76, 175, 128), Color.rgb(53, 149, 141))
            "files" -> intArrayOf(Color.rgb(90, 126, 181), Color.rgb(97, 104, 177))
            else -> intArrayOf(
                Color.rgb(74, 144, 226),
                Color.rgb(88, 114, 196),
                Color.rgb(142, 104, 190),
                Color.rgb(213, 111, 93),
                Color.rgb(61, 156, 172),
            )
        }
        return palette[(sourceAppName.hashCode() and Int.MAX_VALUE) % palette.size]
    }

    /** Applies Rust-provided source colors and keeps the legacy palette as a safe fallback. */
    fun headerBackground(item: OverlayItem): GradientDrawable {
        val start = runCatching { Color.parseColor(item.sourceAppAccentStart) }.getOrNull()
        val end = runCatching { Color.parseColor(item.sourceAppAccentEnd) }.getOrNull()
        if (start == null || end == null) {
            return roundedBackground(headerColor(item.sourceAppName, item.kind), 0f)
        }
        return GradientDrawable(
            GradientDrawable.Orientation.TL_BR,
            intArrayOf(start, end),
        )
    }

    fun detailText(value: String, error: Boolean = false): TextView {
        return TextView(context).apply {
            text = value
            textSize = 11f
            setTextColor(if (error) syncStateColor("error") else secondaryTextColor())
            setPadding(dp(12), dp(3), dp(12), dp(3))
        }
    }

    fun statusText(textRes: Int): TextView {
        return TextView(context).apply {
            setText(textRes)
            textSize = 14f
            gravity = Gravity.CENTER
            setTextColor(secondaryTextColor())
            setPadding(dp(16), dp(48), dp(16), dp(48))
        }
    }
}

/** Deduplicates scaled bitmap decodes and bounds memory caches across overlay views. */
internal class OverlayImageLoader(
    private val mainHandler: Handler,
    private val isPanelActive: () -> Boolean,
) {
    companion object {
        private const val IMAGE_BITMAP_CACHE_BYTES = 16 * 1024 * 1024
        private const val SOURCE_ICON_BITMAP_CACHE_BYTES = 2 * 1024 * 1024
    }

    private data class ImageRequest(
        val path: String,
        val width: Int,
        val height: Int,
        val icon: Boolean,
    )

    @Volatile
    private var imageLoadGeneration = 0
    private val imageDecodeExecutor = reclaimingFixedThreadPool(2)
    private val bitmapCacheLock = Any()
    private val imageBitmapCache = object : LruCache<String, Bitmap>(IMAGE_BITMAP_CACHE_BYTES) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.allocationByteCount
    }
    private val sourceIconBitmapCache =
        object : LruCache<String, Bitmap>(SOURCE_ICON_BITMAP_CACHE_BYTES) {
            override fun sizeOf(key: String, value: Bitmap): Int = value.allocationByteCount
        }
    private val pendingImages = mutableMapOf<ImageRequest, MutableList<(Bitmap?) -> Unit>>()

    /** 同尺寸请求共享一次解码；缓存键包含源文件版本与目标像素尺寸。 */
    fun loadPanelImage(
        imageView: ImageView,
        fallback: View?,
        path: String,
        maxWidth: Int,
        maxHeight: Int,
        icon: Boolean = false,
    ) {
        val token = Any()
        val generation = imageLoadGeneration
        imageView.tag = token
        val request = ImageRequest(path, maxWidth, maxHeight, icon)
        val receive: (Bitmap?) -> Unit = { bitmap ->
            if (isPanelActive() && generation == imageLoadGeneration && imageView.tag === token && bitmap != null) {
                imageView.setImageBitmap(bitmap)
                imageView.visibility = View.VISIBLE
                fallback?.visibility = View.GONE
            }
        }
        pendingImages[request]?.let { callbacks ->
            callbacks.add(receive)
            return
        }
        val callbacks = mutableListOf(receive)
        pendingImages[request] = callbacks
        imageDecodeExecutor.submit {
            if (generation != imageLoadGeneration) return@submit
            val bitmap = try {
                val file = File(path)
                val key = "$path:${file.length()}:${file.lastModified()}:$maxWidth:$maxHeight"
                val cache = if (icon) sourceIconBitmapCache else imageBitmapCache
                synchronized(bitmapCacheLock) { cache.get(key) }
                    ?: decodeScaledBitmap(path, maxWidth, maxHeight)?.also { decoded ->
                        synchronized(bitmapCacheLock) {
                            if (generation == imageLoadGeneration) cache.put(key, decoded)
                        }
                    }
            } catch (error: Exception) {
                Log.w(OVERLAY_PANEL_TAG, "decode overlay image failed: ${error.message}")
                null
            }
            mainHandler.post {
                if (pendingImages[request] !== callbacks) return@post
                pendingImages.remove(request)
                callbacks.forEach { callback -> callback(bitmap) }
            }
        }
    }

    /** 回收或关闭后使旧图片回调失效，避免给另一条记录填图。 */
    fun invalidateImageViews(view: View) {
        if (view is ImageView) view.tag = null
        if (view is ViewGroup) {
            for (index in 0 until view.childCount) invalidateImageViews(view.getChildAt(index))
        }
    }

    /** 面板不可见时释放解码结果；下次 show 会按现有路径重新采样并填充缓存。 */
    fun releaseCaches() {
        pendingImages.clear()
        imageDecodeExecutor.queue.clear()
        synchronized(bitmapCacheLock) {
            imageLoadGeneration += 1
            imageBitmapCache.evictAll()
            sourceIconBitmapCache.evictAll()
        }
    }

    fun shutdown() {
        imageDecodeExecutor.shutdownNow()
        releaseCaches()
    }
}
