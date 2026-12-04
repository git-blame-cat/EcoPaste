package com.ayangweb.eco_paste

import android.Manifest
import android.app.Activity
import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/** Manages Android permissions, device identity, root checks, and gesture/overlay preferences. */
internal object PermissionsAndSettings {
    private const val TAG = "EcoPasteBridge"
    private const val PREFS_NAME = "ecopaste_android"
    private const val KEY_ENGINE_MODE = "engine_mode"
    private const val KEY_MODE_SELECTED = "mode_selected"
    private const val KEY_BACKGROUND_KEEP_ALIVE = "background_keep_alive"
    private const val KEY_GESTURE_ENABLED = "gesture_enabled"
    private const val KEY_GESTURE_HIDE_OVERLAY = "gesture_hide_overlay"
    private const val KEY_GESTURE_POPUP_HEIGHT_PERCENT = "gesture_popup_height_percent"
    private const val KEY_GESTURE_LEFT_WIDTH_DP = "gesture_left_width_dp"
    private const val KEY_GESTURE_LEFT_HEIGHT_DP = "gesture_left_height_dp"
    private const val KEY_GESTURE_RIGHT_WIDTH_DP = "gesture_right_width_dp"
    private const val KEY_GESTURE_RIGHT_HEIGHT_DP = "gesture_right_height_dp"
    private const val ROOT_STATUS_UNKNOWN = "unknown"
    private const val ROOT_STATUS_AUTHORIZED = "authorized"
    private const val ROOT_STATUS_UNAVAILABLE = "unavailable"

    @Volatile
    private var rootAuthorizationStatus = ROOT_STATUS_UNKNOWN

    @Volatile
    var currentEngineMode: String = "foreground" // "root", "foreground"
        private set

    fun initializeEngineMode(context: Context): String {
        val preferences = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val storedMode = preferences.getString(KEY_ENGINE_MODE, "foreground")
        currentEngineMode = if (storedMode == "root") "root" else "foreground"
        if (storedMode != currentEngineMode) {
            preferences.edit().putString(KEY_ENGINE_MODE, currentEngineMode).apply()
        }
        return currentEngineMode
    }

    /** 返回 Android 设置中用户可见的设备名称，未配置时才回退到厂商和型号。 */
    fun getDeviceName(context: Context): String {
        val configuredName = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N_MR1) {
            Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
        } else {
            null
        }
        if (!configuredName.isNullOrBlank()) {
            return configuredName.trim()
        }

        return getDeviceFallbackName()
    }

    /** 返回旧版本使用过的厂商与硬件型号组合，用于修正已持久化的自动名称。 */
    fun getDeviceFallbackName(): String {
        val manufacturer = Build.MANUFACTURER.trim()
        val model = getDeviceModel()
        return if (manufacturer.isEmpty() || model.startsWith(manufacturer, ignoreCase = true)) {
            model
        } else {
            "$manufacturer $model"
        }
    }

    /** 返回设备硬件描述，仅用于识别旧版本自动生成的型号名称。 */
    fun getDeviceModel(): String {
        return Build.MODEL.trim()
    }

    /** 检查所有权限状态并返回 JSON 字符串 */
    fun getPermissionsJson(context: Context): String {
        val preferences = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val overlayGranted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            Settings.canDrawOverlays(context)
        } else {
            true
        }

        val notificationGranted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
        } else {
            true
        }

        val batteryIgnored = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            val pm = context.getSystemService(Context.POWER_SERVICE) as? PowerManager
            pm?.isIgnoringBatteryOptimizations(context.packageName) ?: false
        } else {
            true
        }

        val storageGranted = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            true
        }

        val overlayRunning = isOverlayServiceRunning(context)
        val clipboardMonitorRunning = ClipboardCaptureController.isRootClipboardMonitorReady()
        val gestureMonitorRunning = EcoPasteOverlayService.isGestureMonitorReady()
        if (clipboardMonitorRunning || gestureMonitorRunning) {
            rootAuthorizationStatus = ROOT_STATUS_AUTHORIZED
        }
        val mode = if (currentEngineMode == "root") "full" else "basic"
        val modeSelected = preferences.getBoolean(
            KEY_MODE_SELECTED,
            currentEngineMode == "root",
        )

        val json = JSONObject().apply {
            put("overlayGranted", overlayGranted)
            put("notificationGranted", notificationGranted)
            put("batteryIgnored", batteryIgnored)
            put("storageGranted", storageGranted)
            put("rootStatus", rootAuthorizationStatus)
            put("overlayServiceRunning", overlayRunning)
            put("clipboardMonitorRunning", clipboardMonitorRunning)
            put("gestureMonitorRunning", gestureMonitorRunning)
            put(
                "foregroundCaptureRunning",
                ClipboardCaptureController.isForegroundCaptureRunning(currentEngineMode),
            )
            put("mode", mode)
            put("modeSelected", modeSelected)
        }
        return json.toString()
    }

    /** 根据名称请求权限或跳转设置（保证在主线程执行） */
    fun requestPermissionByName(context: Context, kind: String) {
        val targetContext = EcoPasteBridge.getCurrentActivity() ?: context
        Handler(Looper.getMainLooper()).post {
            try {
                Log.d(TAG, "requestPermissionByName: kind=$kind")
                when (kind) {
                    "overlay" -> requestOverlayPermission(targetContext)
                    "battery" -> requestBatteryOptimization(targetContext)
                    "storage" -> requestStoragePermission(targetContext)
                    "notification" -> {
                        val act = EcoPasteBridge.getCurrentActivity()
                        if (act != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                            requestNotificationPermission(act)
                        } else {
                            openAppNotificationSettings(targetContext)
                        }
                    }
                }
            } catch (e: Exception) {
                Log.e(TAG, "requestPermissionByName failed: ${e.message}", e)
            }
        }
    }

    /** 请求悬浮窗权限 */
    fun requestOverlayPermission(context: Context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            try {
                val intent = Intent(
                    Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                    Uri.parse("package:${context.packageName}"),
                ).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(intent)
            } catch (e: Exception) {
                try {
                    val genericIntent = Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    context.startActivity(genericIntent)
                } catch (e2: Exception) {
                    openAppDetailsSettings(context)
                }
            }
        }
    }

    /** 请求忽略电池优化（加入白名单） */
    fun requestBatteryOptimization(context: Context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            try {
                val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
                    data = Uri.parse("package:${context.packageName}")
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(intent)
            } catch (e: Exception) {
                try {
                    val fallbackIntent = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS).apply {
                        addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    }
                    context.startActivity(fallbackIntent)
                } catch (e2: Exception) {
                    openAppDetailsSettings(context)
                }
            }
        } else {
            openAppDetailsSettings(context)
        }
    }

    /** Opens the app-specific all-files access page on Android 11 and newer. */
    fun requestStoragePermission(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return

        try {
            val intent = Intent(
                Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                Uri.parse("package:${context.packageName}"),
            ).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
        } catch (_: Exception) {
            try {
                val fallbackIntent = Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(fallbackIntent)
            } catch (_: Exception) {
                openAppDetailsSettings(context)
            }
        }
    }

    /** 请求通知权限 */
    fun requestNotificationPermission(activity: Activity) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ActivityCompat.requestPermissions(
                activity,
                arrayOf(Manifest.permission.POST_NOTIFICATIONS),
                1001,
            )
        } else {
            openAppNotificationSettings(activity)
        }
    }

    /** 打开应用系统通知设置页 */
    fun openAppNotificationSettings(context: Context) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).apply {
                    putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                context.startActivity(intent)
            } else {
                openAppDetailsSettings(context)
            }
        } catch (e: Exception) {
            openAppDetailsSettings(context)
        }
    }

    /** 打开应用详情设置页（终极兜底） */
    fun openAppDetailsSettings(context: Context) {
        try {
            val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                data = Uri.parse("package:${context.packageName}")
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            context.startActivity(intent)
        } catch (e: Exception) {
            Log.e(TAG, "openAppDetailsSettings failed: ${e.message}")
        }
    }

    /** 判断 Root 手势监控服务是否正在运行。 */
    fun isOverlayServiceRunning(context: Context): Boolean {
        val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return false
        @Suppress("DEPRECATION")
        for (service in am.getRunningServices(Int.MAX_VALUE)) {
            if (EcoPasteOverlayService::class.java.name == service.service.className) {
                return true
            }
        }
        return false
    }

    /** 执行模拟自动粘贴 */
    fun triggerAutoPaste(): Boolean {
        if (currentEngineMode != "root") return false

        return runRootInputCommand("input keyevent 279") ||
            runRootInputCommand("input keycombination 113 50")
    }

    /** 最小化退回后台（不杀进程） */
    fun minimizeCurrentApp() {
        val act = EcoPasteBridge.getCurrentActivity()
        if (act is MainActivity) {
            act.minimizeToBackground()
        } else if (act != null) {
            act.moveTaskToBack(true)
        }
    }

    /** 用户明确点击授权后才探测 Root，状态查询本身不得触发 su。 */
    fun authorizeRoot(): String {
        val authorized = checkRootAvailable()
        return JSONObject().apply {
            put("success", authorized)
            put("rootStatus", rootAuthorizationStatus)
            put("message", if (authorized) "" else "未取得 Root 授权")
        }.toString()
    }

    /** 在完整与基础产品模式之间切换，并记住用户已经完成选择。 */
    fun setMode(context: Context, mode: String): String {
        if (mode != "full" && mode != "basic") {
            return modeResult(false, currentMode(), "不支持的 Android 运行模式")
        }

        if (mode == "full" && rootAuthorizationStatus != ROOT_STATUS_AUTHORIZED) {
            return modeResult(false, currentMode(), "请先完成 Root 授权")
        }

        currentEngineMode = if (mode == "full") "root" else "foreground"
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(KEY_ENGINE_MODE, currentEngineMode)
            .putBoolean(KEY_MODE_SELECTED, true)
            .apply()
        ClipboardCaptureController.setApplicationContext(context.applicationContext)
        ClipboardCaptureController.refreshClipboardListener(currentEngineMode)
        ensureGestureService(context)
        return modeResult(true, mode, "")
    }

    fun getGestureConfig(context: Context): EcoPasteBridge.GestureConfig {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return EcoPasteBridge.GestureConfig(
            enabled = prefs.getBoolean(KEY_GESTURE_ENABLED, false),
            hideOverlay = prefs.getBoolean(KEY_GESTURE_HIDE_OVERLAY, true),
            popupHeightPercent = prefs.getInt(KEY_GESTURE_POPUP_HEIGHT_PERCENT, 64),
            leftWidthDp = prefs.getInt(KEY_GESTURE_LEFT_WIDTH_DP, 109),
            leftHeightDp = prefs.getInt(KEY_GESTURE_LEFT_HEIGHT_DP, 18),
            rightWidthDp = prefs.getInt(KEY_GESTURE_RIGHT_WIDTH_DP, 106),
            rightHeightDp = prefs.getInt(KEY_GESTURE_RIGHT_HEIGHT_DP, 18),
        )
    }

    /** 缓存原生浮窗刚刚调整的高度，供下一次唤起立即读取。 */
    fun rememberGesturePopupHeightPercent(context: Context, heightPercent: Int) {
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putInt(KEY_GESTURE_POPUP_HEIGHT_PERCENT, heightPercent.coerceIn(30, 90))
            .apply()
    }

    fun isBackgroundKeepAliveEnabled(context: Context): Boolean {
        return context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .getBoolean(KEY_BACKGROUND_KEEP_ALIVE, true)
    }

    fun applyAndroidConfig(
        context: Context,
        backgroundKeepAlive: Boolean,
        enabled: Boolean,
        hideOverlay: Boolean,
        popupHeightPercent: Int,
        leftWidthDp: Int,
        leftHeightDp: Int,
        rightWidthDp: Int,
        rightHeightDp: Int,
    ) {
        val previous = getGestureConfig(context)
        val nextLeftWidthDp = leftWidthDp.coerceIn(0, 180)
        val nextLeftHeightDp = leftHeightDp.coerceIn(0, 96)
        val nextRightWidthDp = rightWidthDp.coerceIn(0, 180)
        val nextRightHeightDp = rightHeightDp.coerceIn(0, 96)
        context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putBoolean(KEY_BACKGROUND_KEEP_ALIVE, backgroundKeepAlive)
            .putBoolean(KEY_GESTURE_ENABLED, enabled)
            .putBoolean(KEY_GESTURE_HIDE_OVERLAY, hideOverlay)
            .putInt(KEY_GESTURE_POPUP_HEIGHT_PERCENT, popupHeightPercent.coerceIn(30, 90))
            .putInt(KEY_GESTURE_LEFT_WIDTH_DP, nextLeftWidthDp)
            .putInt(KEY_GESTURE_LEFT_HEIGHT_DP, nextLeftHeightDp)
            .putInt(KEY_GESTURE_RIGHT_WIDTH_DP, nextRightWidthDp)
            .putInt(KEY_GESTURE_RIGHT_HEIGHT_DP, nextRightHeightDp)
            .apply()

        if (!enabled || currentEngineMode != "root") {
            stopOverlayService(context)
            return
        }

        val monitorGeometryChanged = previous.enabled != enabled ||
            previous.leftWidthDp != nextLeftWidthDp ||
            previous.leftHeightDp != nextLeftHeightDp ||
            previous.rightWidthDp != nextRightWidthDp ||
            previous.rightHeightDp != nextRightHeightDp
        if (isOverlayServiceRunning(context)) {
            EcoPasteOverlayService.notifyConfigChanged(monitorGeometryChanged)
            return
        }

        val overlayGranted = Build.VERSION.SDK_INT < Build.VERSION_CODES.M ||
            Settings.canDrawOverlays(context)
        if (overlayGranted) {
            startOverlayService(context)
        }
    }

    fun ensureGestureService(context: Context) {
        val config = getGestureConfig(context)
        val overlayGranted = Build.VERSION.SDK_INT < Build.VERSION_CODES.M ||
            Settings.canDrawOverlays(context)
        if (currentEngineMode == "root" && config.enabled && overlayGranted) {
            if (!isOverlayServiceRunning(context)) {
                startOverlayService(context)
            }
        } else {
            stopOverlayService(context)
        }
    }

    /** 检测设备是否有 Root 权限 */
    fun checkRootAvailable(): Boolean {
        val available = try {
            val process = ProcessBuilder("su", "-c", "id")
                .redirectErrorStream(true)
                .start()
            if (!waitForProcess(process, 3_000L)) {
                false
            } else {
                process.inputStream.bufferedReader().use { reader ->
                    process.exitValue() == 0 && reader.readText().contains("uid=0")
                }
            }
        } catch (_: Exception) {
            false
        }
        rootAuthorizationStatus = if (available) {
            ROOT_STATUS_AUTHORIZED
        } else {
            ROOT_STATUS_UNAVAILABLE
        }
        return available
    }

    private fun startOverlayService(context: Context) {
        val keepAlive = isBackgroundKeepAliveEnabled(context)
        val intent = Intent(context, EcoPasteOverlayService::class.java)
            .putExtra(EcoPasteOverlayService.EXTRA_FOREGROUND_REQUESTED, keepAlive)
        try {
            if (keepAlive && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
        } catch (e: Exception) {
            Log.e(TAG, "start overlay service failed: ${e.message}")
        }
    }

    private fun stopOverlayService(context: Context) {
        val intent = Intent(context, EcoPasteOverlayService::class.java)
        try {
            context.stopService(intent)
        } catch (e: Exception) {
            Log.e(TAG, "stop overlay service failed: ${e.message}")
        }
    }

    /** Root 模式直接向仍持有焦点的原应用输入框注入系统粘贴键。 */
    private fun runRootInputCommand(command: String): Boolean {
        return try {
            val process = ProcessBuilder("su", "-c", command)
                .redirectErrorStream(true)
                .start()
            val completed = process.waitFor(2, TimeUnit.SECONDS)
            if (!completed) {
                process.destroy()
                Log.w(TAG, "root paste command timed out: $command")
                false
            } else {
                val success = process.exitValue() == 0
                if (!success) {
                    Log.w(TAG, "root paste command failed: $command")
                }
                success
            }
        } catch (error: Exception) {
            Log.w(TAG, "root paste command error: ${error.message}")
            false
        }
    }

    private fun currentMode(): String {
        return if (currentEngineMode == "root") "full" else "basic"
    }

    private fun modeResult(
        success: Boolean,
        mode: String,
        message: String,
    ): String {
        return JSONObject().apply {
            put("success", success)
            put("mode", mode)
            put("message", message)
        }.toString()
    }

    /** Waits for short root commands without depending on newer Android Process APIs. */
    private fun waitForProcess(process: Process, timeoutMs: Long): Boolean {
        val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
        while (System.nanoTime() < deadline) {
            try {
                process.exitValue()
                return true
            } catch (_: IllegalThreadStateException) {
                try {
                    Thread.sleep(50L)
                } catch (_: InterruptedException) {
                    Thread.currentThread().interrupt()
                    process.destroy()
                    return false
                }
            }
        }
        process.destroy()
        return false
    }
}
