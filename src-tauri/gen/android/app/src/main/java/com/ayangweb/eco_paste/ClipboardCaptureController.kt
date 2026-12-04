package com.ayangweb.eco_paste

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.os.Build
import android.os.PersistableBundle
import android.util.Log
import android.util.LruCache
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream

/** Coordinates foreground/root clipboard listeners, writeback markers, and source app metadata. */
internal object ClipboardCaptureController {
    private const val TAG = "EcoPasteBridge"
    private const val CLIPBOARD_WRITEBACK_MARKER = "com.ayangweb.eco_paste.WRITEBACK"
    private const val SOURCE_APP_CACHE_BYTES = 4 * 1024 * 1024

    private data class SourceAppMetadata(
        val packageName: String,
        val appName: String,
        val iconPng: ByteArray,
    )

    private var applicationContext: Context? = null
    private var clipboardManager: ClipboardManager? = null
    private var clipboardListenerRegistered = false
    private var rootClipboardMonitor: RootClipboardMonitor? = null
    private var foregroundCaptureActive = false
    private val sourceAppCache = object : LruCache<String, SourceAppMetadata>(
        SOURCE_APP_CACHE_BYTES,
    ) {
        override fun sizeOf(key: String, value: SourceAppMetadata): Int {
            return value.iconPng.size + (value.packageName.length + value.appName.length) * 2
        }
    }
    private val clipboardChangeListeners = mutableListOf<(String) -> Unit>()
    private var lastCapturedText: String? = null
    private var lastCapturedTimestamp = Long.MIN_VALUE
    private var legacyClipboardSequence = 0L
    private val clipChangedListener = ClipboardManager.OnPrimaryClipChangedListener {
        captureClipboardChange(clipboardManager, true)
    }

    fun setApplicationContext(context: Context) {
        applicationContext = context.applicationContext
    }

    fun isRootClipboardMonitorReady(): Boolean {
        return rootClipboardMonitor?.isReady() == true
    }

    fun isForegroundCaptureRunning(engineMode: String): Boolean {
        return engineMode == "foreground" && foregroundCaptureActive && clipboardListenerRegistered
    }

    /** Foreground mode listens only while EcoPaste owns a visible activity. */
    @Synchronized
    fun setForegroundCaptureActive(active: Boolean, engineMode: String) {
        foregroundCaptureActive = active
        refreshClipboardListener(engineMode)
        if (active) {
            if (engineMode == "root") {
                rootClipboardMonitor?.requestCapture()
            } else if (engineMode == "foreground") {
                captureClipboardChange(clipboardManager, false)
            }
        }
    }

    /** 注册剪贴板变更监听 */
    fun addClipboardListener(listener: (String) -> Unit) {
        clipboardChangeListeners.add(listener)
    }

    /** Reconciles the foreground callback and the privileged event-driven root helper. */
    @Synchronized
    fun refreshClipboardListener(engineMode: String) {
        val context = applicationContext ?: return
        val manager = clipboardManager
            ?: (context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager).also {
                clipboardManager = it
            }
        val shouldListen = engineMode == "foreground" && foregroundCaptureActive
        if (shouldListen != clipboardListenerRegistered && manager != null) {
            try {
                if (shouldListen) {
                    manager.addPrimaryClipChangedListener(clipChangedListener)
                } else {
                    manager.removePrimaryClipChangedListener(clipChangedListener)
                }
                clipboardListenerRegistered = shouldListen
            } catch (error: Exception) {
                Log.w(TAG, "update clipboard listener failed: ${error.message}")
            }
        }

        if (engineMode == "root") {
            val monitor = rootClipboardMonitor ?: RootClipboardMonitor(context) { text, timestamp, sourcePackage ->
                onClipboardCaptured(text, timestamp, true, sourcePackage)
            }.also {
                rootClipboardMonitor = it
            }
            monitor.start()
        } else {
            rootClipboardMonitor?.stop()
            rootClipboardMonitor = null
        }
    }

    /** Reads and dispatches one native clipboard event without any periodic polling. */
    @Synchronized
    fun captureClipboardChange(
        manager: ClipboardManager?,
        confirmedChange: Boolean,
        sourcePackage: String? = null,
    ) {
        try {
            val description = manager?.primaryClipDescription ?: return
            if (description.extras?.getBoolean(CLIPBOARD_WRITEBACK_MARKER, false) == true) {
                return
            }
            val timestamp = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                description.timestamp
            } else {
                0L
            }
            if (!confirmedChange && timestamp > 0L && timestamp == lastCapturedTimestamp) return

            val clip = manager?.primaryClip ?: return
            if (clip.itemCount <= 0) return
            val context = applicationContext ?: return
            val text = clip.getItemAt(0).coerceToText(context)?.toString() ?: return
            onClipboardCaptured(text, timestamp, confirmedChange, sourcePackage)
        } catch (error: Exception) {
            Log.d(TAG, "read clipboard change failed: ${error.message}")
        }
    }

    /** Writes a marked clip so native capture never turns synchronized content into a local event. */
    fun writeClipboardText(context: Context, text: String) {
        val clip = ClipData.newPlainText("EcoPaste", text)
        clip.description.extras = PersistableBundle().apply {
            putBoolean(CLIPBOARD_WRITEBACK_MARKER, true)
        }
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
            ?: throw IllegalStateException("clipboard service unavailable")
        manager.setPrimaryClip(clip)
    }

    /** Deduplicates multiple native callbacks for the same system clipboard generation. */
    @Synchronized
    fun onClipboardCaptured(
        text: String,
        timestamp: Long,
        confirmedChange: Boolean,
        sourcePackage: String? = null,
    ) {
        if (text.isBlank()) return
        val captureTimestamp = when {
            timestamp > 0L -> timestamp
            confirmedChange -> ++legacyClipboardSequence
            text != lastCapturedText -> ++legacyClipboardSequence
            else -> lastCapturedTimestamp
        }
        if (text == lastCapturedText && captureTimestamp == lastCapturedTimestamp) return
        val source = resolveSourceApp(sourcePackage)
        try {
            if (!EcoPasteBridge.captureClipboardText(
                    text,
                    source.packageName,
                    source.appName,
                    source.iconPng,
                )
            ) return
        } catch (error: Throwable) {
            Log.w(TAG, "send clipboard capture to Rust failed: ${error.message}")
            return
        }
        lastCapturedText = text
        lastCapturedTimestamp = captureTimestamp
        for (listener in clipboardChangeListeners) {
            try {
                listener(text)
            } catch (_: Exception) {}
        }
    }

    /** Reuses the clipboard source cache for explicit Android shares. */
    fun shareSourceApp(packageName: String?): JSONObject? {
        val source = resolveSourceApp(packageName)
        if (source.packageName.isBlank()) return null
        return JSONObject()
            .put("packageName", source.packageName)
            .put("appName", source.appName)
            .put("iconPng", JSONArray(source.iconPng.map { it.toInt() and 0xff }))
    }

    /** Resolves only an explicitly observed package and falls back to an unknown source. */
    private fun resolveSourceApp(packageName: String?): SourceAppMetadata {
        val context = applicationContext
        if (context == null || packageName.isNullOrBlank()) {
            return SourceAppMetadata("", "", byteArrayOf())
        }
        sourceAppCache[packageName]?.let { return it }
        return try {
            val packageManager = context.packageManager
            val applicationInfo = packageManager.getApplicationInfo(packageName, 0)
            val appName = packageManager.getApplicationLabel(applicationInfo).toString()
            val drawable = packageManager.getApplicationIcon(applicationInfo)
            val bitmap = Bitmap.createBitmap(128, 128, Bitmap.Config.ARGB_8888)
            val canvas = Canvas(bitmap)
            drawable.setBounds(0, 0, bitmap.width, bitmap.height)
            drawable.draw(canvas)
            val iconPng = ByteArrayOutputStream().use { stream ->
                bitmap.compress(Bitmap.CompressFormat.PNG, 100, stream)
                stream.toByteArray()
            }
            bitmap.recycle()
            SourceAppMetadata(packageName, appName.ifBlank { packageName }, iconPng).also {
                sourceAppCache.put(packageName, it)
            }
        } catch (error: Exception) {
            Log.d(TAG, "resolve clipboard source app failed for $packageName: ${error.message}")
            SourceAppMetadata(packageName, packageName, byteArrayOf())
        }
    }
}
