package com.ayangweb.eco_paste

import android.app.Activity
import android.content.ClipboardManager
import android.content.Context
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.lang.ref.WeakReference

/** JNI-stable facade forwarding Android native operations to internal collaborators. */
object EcoPasteBridge {
    data class GestureConfig(
        val enabled: Boolean,
        val hideOverlay: Boolean,
        val popupHeightPercent: Int,
        val leftWidthDp: Int,
        val leftHeightDp: Int,
        val rightWidthDp: Int,
        val rightHeightDp: Int,
    )

    private var currentActivityRef: WeakReference<Activity>? = null
    private var syncStatusChangedListener: (() -> Unit)? = null
    private var clipboardDataChangedListener: (() -> Unit)? = null

    @JvmStatic external fun initNdkContext(context: Context)
    @JvmStatic external fun loadOverlayItemsJson(keyword: String, limit: Int): String
    @JvmStatic external fun loadOverlaySyncStatusJson(): String
    @JvmStatic external fun loadOverlayCloudRecordsJson(beforeCursor: Long, limit: Int): String
    @JvmStatic external fun syncOverlayItemJson(id: String, target: String): String
    @JvmStatic external fun reconnectOverlayPeer(deviceId: String): Boolean
    @JvmStatic external fun reconnectOverlayCloud(): Boolean
    @JvmStatic external fun captureClipboardText(
        text: String,
        packageName: String,
        appName: String,
        iconPng: ByteArray,
    ): Boolean
    @JvmStatic external fun pasteOverlayItem(id: String): Boolean
    @JvmStatic external fun persistOverlayPanelHeightPercent(heightPercent: Int): Boolean
    @JvmStatic external fun notifySyncDefaultNetworkChanged(): Boolean
    @JvmStatic external fun notifySyncDefaultNetworkLost(): Boolean
    @JvmStatic external fun notifySyncLanNetworkChanged(interfaceAddresses: String): Boolean
    @JvmStatic external fun notifySyncLanNetworkLost(): Boolean
    @JvmStatic external fun notifySyncStatusRefresh()
    @JvmStatic external fun refreshAutomaticDeviceName(name: String)
    @JvmStatic external fun receiveShare(payload: String): String
    @JvmStatic external fun isShareRuntimeReady(): Boolean

    @JvmStatic
    fun setSyncStatusChangedListener(listener: (() -> Unit)?) {
        syncStatusChangedListener = listener
    }

    @JvmStatic
    fun onSyncStatusChanged() {
        Handler(Looper.getMainLooper()).post { syncStatusChangedListener?.invoke() }
    }

    @JvmStatic
    fun setClipboardDataChangedListener(listener: (() -> Unit)?) {
        clipboardDataChangedListener = listener
    }

    @JvmStatic
    fun onClipboardDataChanged() {
        Handler(Looper.getMainLooper()).post { clipboardDataChangedListener?.invoke() }
    }

    @JvmStatic
    fun setCurrentActivity(activity: Activity?) {
        currentActivityRef = if (activity != null) WeakReference(activity) else null
    }

    @JvmStatic
    fun getCurrentActivity(): Activity? = currentActivityRef?.get()

    /** 复用前端页面就绪通知，结束当前主窗口的原生启动画面。 */
    @JvmStatic
    fun onWindowReady() {
        val activity = getCurrentActivity() as? MainActivity ?: return
        activity.runOnUiThread { activity.onStartupContentReady() }
    }

    @JvmStatic
    fun logFileAction(stage: String, message: String) =
        SafTransferManager.logFileAction(stage, message)

    @JvmStatic
    fun openClipboardFile(context: Context, path: String): String =
        SafTransferManager.openClipboardFile(context, path)

    @JvmStatic
    fun openClipboardUri(context: Context, uriValue: String, fallbackName: String): String =
        SafTransferManager.openClipboardUri(context, uriValue, fallbackName)

    @JvmStatic
    fun saveClipboardFile(context: Context, path: String): String =
        SafTransferManager.saveClipboardFile(context, path)

    @JvmStatic
    fun pickRemoteDownloadTarget(context: Context): String =
        SafTransferManager.pickRemoteDownloadTarget()

    @JvmStatic
    fun openRemoteDownloadSink(
        context: Context,
        targetUriValue: String,
        fileName: String,
        mimeType: String,
        directoryArchive: Boolean,
    ): String = SafTransferManager.openRemoteDownloadSink(
        context,
        targetUriValue,
        fileName,
        mimeType,
        directoryArchive,
    )

    @JvmStatic
    fun finishRemoteDownloadSink(context: Context, token: String, success: Boolean): String =
        SafTransferManager.finishRemoteDownloadSink(context, token, success)

    @JvmStatic
    fun cancelRemoteDownloadSink(token: String): Boolean =
        SafTransferManager.cancelRemoteDownloadSink(token)

    @JvmStatic
    fun discardRemoteDownloadDocument(context: Context, uriValue: String): String =
        SafTransferManager.discardRemoteDownloadDocument(context, uriValue)

    @JvmStatic
    fun isRemoteDownloadDocumentAvailable(
        context: Context,
        uriValue: String,
        expectedSize: Long,
        directory: Boolean,
    ): Boolean = SafTransferManager.isRemoteDownloadDocumentAvailable(
        context,
        uriValue,
        expectedSize,
        directory,
    )

    @JvmStatic
    fun openRemoteDownloadSource(context: Context, uriValue: String): Int =
        SafTransferManager.openRemoteDownloadSource(context, uriValue)

    @JvmStatic
    fun openPackageInstaller(context: Context, path: String): String =
        SafTransferManager.openPackageInstaller(context, path)

    @JvmStatic
    fun initialize(context: Context) {
        val appContext = context.applicationContext
        SafArchiveExtractor.clearStagedApkCache(context)
        val engineMode = PermissionsAndSettings.initializeEngineMode(context)
        ClipboardCaptureController.setApplicationContext(appContext)
        ClipboardCaptureController.refreshClipboardListener(engineMode)
        LanNetworkMonitor.initialize(appContext)
        if (isShareRuntimeReady()) EcoPasteShareReceiver.onRuntimeReady()
    }

    @JvmStatic
    fun onSyncRuntimeReady() {
        EcoPasteShareReceiver.onRuntimeReady()
        LanNetworkMonitor.onSyncRuntimeReady()
    }

    @JvmStatic
    fun setForegroundCaptureActive(active: Boolean) =
        ClipboardCaptureController.setForegroundCaptureActive(
            active,
            PermissionsAndSettings.currentEngineMode,
        )

    @JvmStatic
    fun setLanDiscoveryEnabled(context: Context, enabled: Boolean) =
        LanNetworkMonitor.setLanDiscoveryEnabled(context, enabled)

    @JvmStatic
    fun getDeviceName(context: Context): String = PermissionsAndSettings.getDeviceName(context)

    @JvmStatic
    fun getDeviceFallbackName(): String = PermissionsAndSettings.getDeviceFallbackName()

    @JvmStatic
    fun getDeviceModel(): String = PermissionsAndSettings.getDeviceModel()

    @JvmStatic
    fun getPermissionsJson(context: Context): String =
        PermissionsAndSettings.getPermissionsJson(context)

    @JvmStatic
    fun requestPermissionByName(context: Context, kind: String) =
        PermissionsAndSettings.requestPermissionByName(context, kind)

    @JvmStatic
    fun requestOverlayPermission(context: Context) =
        PermissionsAndSettings.requestOverlayPermission(context)

    @JvmStatic
    fun requestBatteryOptimization(context: Context) =
        PermissionsAndSettings.requestBatteryOptimization(context)

    @JvmStatic
    fun requestStoragePermission(context: Context) =
        PermissionsAndSettings.requestStoragePermission(context)

    @JvmStatic
    fun requestNotificationPermission(activity: Activity) =
        PermissionsAndSettings.requestNotificationPermission(activity)

    @JvmStatic
    fun openAppNotificationSettings(context: Context) =
        PermissionsAndSettings.openAppNotificationSettings(context)

    @JvmStatic
    fun openAppDetailsSettings(context: Context) =
        PermissionsAndSettings.openAppDetailsSettings(context)

    @JvmStatic
    fun isOverlayServiceRunning(context: Context): Boolean =
        PermissionsAndSettings.isOverlayServiceRunning(context)

    @JvmStatic
    fun triggerAutoPaste(): Boolean = PermissionsAndSettings.triggerAutoPaste()

    @JvmStatic
    fun minimizeCurrentApp(context: Context) = PermissionsAndSettings.minimizeCurrentApp()

    @JvmStatic
    fun authorizeRoot(): String = PermissionsAndSettings.authorizeRoot()

    @JvmStatic
    fun setMode(context: Context, mode: String): String =
        PermissionsAndSettings.setMode(context, mode)

    @JvmStatic
    fun getGestureConfig(context: Context): GestureConfig =
        PermissionsAndSettings.getGestureConfig(context)

    @JvmStatic
    fun rememberGesturePopupHeightPercent(context: Context, heightPercent: Int) =
        PermissionsAndSettings.rememberGesturePopupHeightPercent(context, heightPercent)

    fun isBackgroundKeepAliveEnabled(context: Context): Boolean =
        PermissionsAndSettings.isBackgroundKeepAliveEnabled(context)

    @JvmStatic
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
    ) = PermissionsAndSettings.applyAndroidConfig(
        context,
        backgroundKeepAlive,
        enabled,
        hideOverlay,
        popupHeightPercent,
        leftWidthDp,
        leftHeightDp,
        rightWidthDp,
        rightHeightDp,
    )

    @JvmStatic
    fun ensureGestureService(context: Context) = PermissionsAndSettings.ensureGestureService(context)

    fun addClipboardListener(listener: (String) -> Unit) =
        ClipboardCaptureController.addClipboardListener(listener)

    @JvmStatic
    fun captureClipboardChange(
        manager: ClipboardManager?,
        confirmedChange: Boolean,
        sourcePackage: String? = null,
    ) = ClipboardCaptureController.captureClipboardChange(manager, confirmedChange, sourcePackage)

    @JvmStatic
    fun writeClipboardText(context: Context, text: String) =
        ClipboardCaptureController.writeClipboardText(context, text)

    @JvmStatic
    fun onClipboardCaptured(
        text: String,
        timestamp: Long,
        confirmedChange: Boolean,
        sourcePackage: String? = null,
    ) = ClipboardCaptureController.onClipboardCaptured(
        text,
        timestamp,
        confirmedChange,
        sourcePackage,
    )

    fun shareSourceApp(packageName: String?): JSONObject? =
        ClipboardCaptureController.shareSourceApp(packageName)

    @JvmStatic
    fun checkRootAvailable(): Boolean = PermissionsAndSettings.checkRootAvailable()
}
