package com.ayangweb.eco_paste

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.util.Log
import androidx.core.content.FileProvider
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileNotFoundException
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread

/** Handles SAF document transfers, clipboard file actions, and APK installer launches. */
internal object SafTransferManager {
    private const val TAG = "EcoPasteBridge"
    private const val FILE_ACTION_TAG = "EcoPasteFileAction"

    private data class RemoteDownloadSink(
        val uri: Uri,
        val parentUri: Uri,
        val finalName: String,
        val workerCompleted: CountDownLatch? = null,
        val workerError: AtomicReference<String?>? = null,
        val canceled: AtomicBoolean = AtomicBoolean(false),
        val cleanupRequested: AtomicBoolean = AtomicBoolean(false),
        val cleanupStarted: AtomicBoolean = AtomicBoolean(false),
    )

    private val remoteDownloadSinks = ConcurrentHashMap<String, RemoteDownloadSink>()
    private val remoteDownloadCommitLock = Any()

    /** Stable logcat channel for end-to-end Android file action diagnostics. */
    fun logFileAction(stage: String, message: String) {
        Log.w(FILE_ACTION_TAG, "$stage | $message")
    }

    /** Opens one validated clipboard file through the package installer (for APKs) or system chooser. */
    fun openClipboardFile(context: Context, path: String): String {
        logFileAction("native.open.start", "path=$path")
        return try {
            val file = File(path)
            if (!file.isFile) {
                logFileAction("native.open.missing", "exists=${file.exists()} path=$path")
                return fileActionResult("missing")
            }

            val uri = FileProvider.getUriForFile(
                context,
                "${context.packageName}.fileprovider",
                file,
            )
            val resolvedMimeType = SafArchiveExtractor.mimeType(file)
            logFileAction("native.open.uri", "mime=$resolvedMimeType uri=$uri")
            if (SafArchiveExtractor.isApkFile(file.name, resolvedMimeType)) {
                return launchUriAction(
                    context,
                    uri,
                    file.name,
                    SafArchiveExtractor.APK_MIME_TYPE,
                    useChooser = false,
                )
            }
            launchUriAction(context, uri, file.name, resolvedMimeType, useChooser = true)
        } catch (error: Throwable) {
            Log.e(FILE_ACTION_TAG, "native.open.failed | ${error.message}", error)
            fileActionResult("failed", error.message.orEmpty())
        }
    }

    /** Opens an externally saved SAF URI, staging APKs through FileProvider so PackageInstaller can read them. */
    fun openClipboardUri(context: Context, uriValue: String, fallbackName: String): String {
        logFileAction("native.open_uri.start", "uri=$uriValue")
        return try {
            val uri = Uri.parse(uriValue)
            var displayName = fallbackName.trim()
            var documentMime: String? = null
            val projection = arrayOf(
                OpenableColumns.DISPLAY_NAME,
                DocumentsContract.Document.COLUMN_MIME_TYPE,
            )
            context.contentResolver.query(uri, projection, null, null, null)?.use { cursor ->
                if (!cursor.moveToFirst()) {
                    logFileAction("native.open_uri.missing", "uri=$uriValue")
                    return fileActionResult("missing")
                }
                val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIndex >= 0 && !cursor.isNull(nameIndex)) {
                    val queriedName = cursor.getString(nameIndex).trim()
                    if (queriedName.isNotEmpty()) displayName = queriedName
                }
                val mimeIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
                if (mimeIndex >= 0 && !cursor.isNull(mimeIndex)) {
                    documentMime = cursor.getString(mimeIndex)
                }
            } ?: run {
                logFileAction("native.open_uri.missing", "null cursor uri=$uriValue")
                return fileActionResult("missing")
            }

            if (documentMime == DocumentsContract.Document.MIME_TYPE_DIR) {
                return fileActionResult("failed", "directory cannot be opened")
            }
            val safeName = displayName.ifEmpty { "file" }
            val resolvedMimeType = when {
                SafArchiveExtractor.isApkFile(safeName, documentMime) ->
                    SafArchiveExtractor.APK_MIME_TYPE
                !documentMime.isNullOrBlank() && documentMime != "application/octet-stream" ->
                    documentMime!!
                else -> SafArchiveExtractor.mimeType(safeName)
            }
            logFileAction("native.open_uri.resolved", "name=$safeName mime=$resolvedMimeType")

            if (SafArchiveExtractor.isApkFile(safeName, resolvedMimeType)) {
                val stagedFile = SafArchiveExtractor.stageApkFromUri(context, uri, safeName)
                    ?: return fileActionResult("missing")
                val installerUri = FileProvider.getUriForFile(
                    context,
                    "${context.packageName}.fileprovider",
                    stagedFile,
                )
                return launchUriAction(
                    context,
                    installerUri,
                    safeName,
                    SafArchiveExtractor.APK_MIME_TYPE,
                    useChooser = false,
                )
            }

            launchUriAction(context, uri, safeName, resolvedMimeType, useChooser = true)
        } catch (error: FileNotFoundException) {
            logFileAction("native.open_uri.missing", error.message.orEmpty())
            fileActionResult("missing")
        } catch (error: Throwable) {
            Log.e(FILE_ACTION_TAG, "native.open_uri.failed | ${error.message}", error)
            fileActionResult("failed", error.message.orEmpty())
        }
    }

    /** Exports one validated clipboard file through Android's Storage Access Framework. */
    fun saveClipboardFile(context: Context, path: String): String {
        logFileAction("native.save.start", "package=${context.packageName} path=$path")
        val file = File(path)
        if (!file.isFile) {
            logFileAction("native.save.missing", "exists=${file.exists()} path=$path")
            return fileActionResult("missing")
        }
        val activity = EcoPasteBridge.getCurrentActivity() as? MainActivity
        if (activity == null) {
            logFileAction("native.save.unavailable", "MainActivity is not available")
            return fileActionResult("unavailable")
        }
        val result = AtomicReference(fileActionResult("failed"))
        val completed = CountDownLatch(1)

        Handler(Looper.getMainLooper()).post {
            val resolvedMimeType = SafArchiveExtractor.mimeType(file)
            logFileAction(
                "native.save.picker",
                "name=${file.name} mime=$resolvedMimeType",
            )
            activity.createDocument(file.name, resolvedMimeType) { targetUri ->
                if (targetUri == null) {
                    logFileAction("native.save.cancelled", "picker returned no URI")
                    result.set(fileActionResult("cancelled"))
                    completed.countDown()
                    return@createDocument
                }
                logFileAction("native.save.copy.start", "target=$targetUri")
                thread(name = "EcoPasteFileExport") {
                    try {
                        FileInputStream(file).use { input ->
                            activity.contentResolver.openOutputStream(targetUri, "w").use { output ->
                                requireNotNull(output) { "destination stream unavailable" }
                                input.copyTo(output)
                            }
                        }
                        logFileAction("native.save.success", "target=$targetUri")
                        result.set(fileActionResult("success"))
                    } catch (error: Throwable) {
                        Log.e(FILE_ACTION_TAG, "native.save.failed | ${error.message}", error)
                        result.set(fileActionResult("failed", error.message.orEmpty()))
                    } finally {
                        completed.countDown()
                    }
                }
            }
        }

        if (!completed.await(10, TimeUnit.MINUTES)) {
            logFileAction("native.save.timeout", "document picker timed out")
            return fileActionResult("failed", "document picker timed out")
        }
        return result.get()
    }

    /** Prompts before a remote download and returns only a Storage Access Framework URI. */
    fun pickRemoteDownloadTarget(): String {
        val activity = EcoPasteBridge.getCurrentActivity() as? MainActivity
            ?: return remoteDownloadTargetResult("unavailable")
        val result = AtomicReference(remoteDownloadTargetResult("failed"))
        val completed = CountDownLatch(1)
        Handler(Looper.getMainLooper()).post {
            val callback: (Uri?) -> Unit = { targetUri ->
                if (targetUri == null) {
                    result.set(remoteDownloadTargetResult("cancelled"))
                } else {
                    try {
                        activity.contentResolver.takePersistableUriPermission(
                            targetUri,
                            Intent.FLAG_GRANT_READ_URI_PERMISSION or
                                Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                        )
                    } catch (error: SecurityException) {
                        Log.w(FILE_ACTION_TAG, "persist tree permission failed", error)
                    }
                    result.set(
                        remoteDownloadTargetResult(
                            "success",
                            targetUri.toString(),
                        ),
                    )
                }
                completed.countDown()
            }
            activity.openDocumentTree(callback)
        }
        if (!completed.await(10, TimeUnit.MINUTES)) {
            return remoteDownloadTargetResult("failed", message = "document picker timed out")
        }
        return result.get()
    }

    /** Opens a user-selected destination as a raw descriptor for Rust's authenticated stream. */
    fun openRemoteDownloadSink(
        context: Context,
        targetUriValue: String,
        fileName: String,
        mimeType: String,
        directoryArchive: Boolean,
    ): String {
        var temporaryUri: Uri? = null
        var detachedFd: Int? = null
        var registeredToken: String? = null
        var registeredSink: RemoteDownloadSink? = null
        var directoryWorkerStarted = false
        var directoryReadPipe: ParcelFileDescriptor? = null
        var directoryWritePipe: ParcelFileDescriptor? = null
        return try {
            val targetUri = Uri.parse(targetUriValue)
            val finalName = SafArchiveExtractor.safeRemoteName(fileName)
            val token = UUID.randomUUID().toString()
            val parent = DocumentsContract.buildDocumentUriUsingTree(
                targetUri,
                DocumentsContract.getTreeDocumentId(targetUri),
            )
            val temporaryName = ".${finalName}.ecopaste-${token.take(8)}.part"
            temporaryUri = requireNotNull(
                DocumentsContract.createDocument(
                    context.contentResolver,
                    parent,
                    if (directoryArchive) DocumentsContract.Document.MIME_TYPE_DIR else mimeType,
                    temporaryName,
                ),
            ) { "destination document unavailable" }
            val destinationUri = requireNotNull(temporaryUri)

            if (!directoryArchive) {
                val descriptor = requireNotNull(
                    context.contentResolver.openFileDescriptor(destinationUri, "w"),
                ) { "destination descriptor unavailable" }
                val fd = descriptor.detachFd()
                descriptor.close()
                detachedFd = fd
                val sink = RemoteDownloadSink(destinationUri, parent, finalName)
                remoteDownloadSinks[token] = sink
                registeredToken = token
                registeredSink = sink
                val result = remoteDownloadSinkResult("success", fd, token)
                temporaryUri = null
                registeredToken = null
                registeredSink = null
                detachedFd = null
                return result
            }

            val pipe = ParcelFileDescriptor.createPipe()
            val readPipe = pipe[0]
            val writePipe = pipe[1]
            directoryReadPipe = readPipe
            directoryWritePipe = writePipe
            val completed = CountDownLatch(1)
            val workerError = AtomicReference<String?>(null)
            val sink = RemoteDownloadSink(
                destinationUri,
                parent,
                finalName,
                completed,
                workerError,
            )
            remoteDownloadSinks[token] = sink
            registeredToken = token
            registeredSink = sink
            thread(name = "EcoPasteRemoteDirectory") {
                try {
                    ParcelFileDescriptor.AutoCloseInputStream(readPipe).use { input ->
                        SafArchiveExtractor.extractArchiveToTree(
                            context,
                            input,
                            destinationUri,
                            sink.canceled,
                        )
                    }
                } catch (error: Throwable) {
                    workerError.set(error.message ?: error.javaClass.simpleName)
                    if (!sink.canceled.get()) {
                        Log.e(FILE_ACTION_TAG, "remote directory extraction failed", error)
                    }
                } finally {
                    completed.countDown()
                    if (sink.cleanupRequested.get()) {
                        deleteRemoteDownloadSink(context, sink)
                    }
                }
            }
            directoryWorkerStarted = true
            val fd = writePipe.detachFd()
            detachedFd = fd
            writePipe.close()
            directoryReadPipe = null
            directoryWritePipe = null
            val result = remoteDownloadSinkResult("success", fd, token)
            temporaryUri = null
            registeredToken = null
            registeredSink = null
            detachedFd = null
            result
        } catch (error: Throwable) {
            registeredToken?.let(remoteDownloadSinks::remove)
            detachedFd?.let { fd ->
                try {
                    ParcelFileDescriptor.adoptFd(fd).close()
                } catch (_: Throwable) {
                    // The descriptor may already have been transferred or closed.
                }
            }
            try {
                directoryWritePipe?.close()
            } catch (_: Throwable) {
                // Closing the detached descriptor above is sufficient when ownership moved.
            }
            if (!directoryWorkerStarted) {
                try {
                    directoryReadPipe?.close()
                } catch (_: Throwable) {
                    // The descriptor may already have been closed during failed startup.
                }
            }
            val sink = registeredSink
            if (sink != null) {
                if (sink.workerCompleted != null && !directoryWorkerStarted) {
                    sink.workerCompleted.countDown()
                }
                requestRemoteDownloadCleanup(context, sink)
            } else {
                temporaryUri?.let { uri ->
                    try {
                        DocumentsContract.deleteDocument(context.contentResolver, uri)
                    } catch (_: Throwable) {
                        // The provider may already have removed the temporary document.
                    }
                }
            }
            Log.e(FILE_ACTION_TAG, "open remote download sink failed", error)
            remoteDownloadSinkResult("failed", message = error.message.orEmpty())
        }
    }

    /** Commits an atomic tree download or removes every partial destination on failure. */
    fun finishRemoteDownloadSink(context: Context, token: String, success: Boolean): String {
        val sink = remoteDownloadSinks[token]
            ?: return fileActionResult("failed", "download destination is no longer available")
        return try {
            val workerFinished = sink.workerCompleted?.await(10, TimeUnit.MINUTES) ?: true
            val canceled = !success || sink.canceled.get()
            if (!workerFinished) {
                requestRemoteDownloadCleanup(context, sink)
                return fileActionResult(
                    if (canceled) "cancelled" else "failed",
                    if (canceled) "" else "directory extraction timed out",
                )
            }
            val workerError = sink.workerError?.get()
            if (canceled || workerError != null) {
                requestRemoteDownloadCleanup(context, sink)
                return fileActionResult(
                    if (canceled) "cancelled" else "failed",
                    workerError.orEmpty(),
                )
            }
            val committedUri = synchronized(remoteDownloadCommitLock) {
                val finalName = SafArchiveExtractor.nonConflictingRemoteName(
                    context,
                    sink.parentUri,
                    sink.finalName,
                )
                requireNotNull(
                    DocumentsContract.renameDocument(
                        context.contentResolver,
                        sink.uri,
                        finalName,
                    ),
                ) { "unable to finalize destination document" }
            }
            fileActionResult("success", uri = committedUri.toString())
        } catch (error: Throwable) {
            requestRemoteDownloadCleanup(context, sink)
            Log.e(FILE_ACTION_TAG, "finish remote download sink failed", error)
            fileActionResult("failed", error.message.orEmpty())
        } finally {
            remoteDownloadSinks.remove(token, sink)
        }
    }

    /** Signals a directory extraction worker without waiting for the blocking finalizer. */
    fun cancelRemoteDownloadSink(token: String): Boolean {
        val sink = remoteDownloadSinks[token] ?: return false
        sink.canceled.set(true)
        return true
    }

    /** Removes one completed child document when a multi-file batch is rolled back. */
    fun discardRemoteDownloadDocument(context: Context, uriValue: String): String {
        return try {
            DocumentsContract.deleteDocument(context.contentResolver, Uri.parse(uriValue))
            fileActionResult("success")
        } catch (_: FileNotFoundException) {
            fileActionResult("success")
        } catch (error: Throwable) {
            Log.e(FILE_ACTION_TAG, "discard remote download document failed", error)
            fileActionResult("failed", error.message.orEmpty())
        }
    }

    /** Checks one previously committed SAF document without scanning user storage. */
    fun isRemoteDownloadDocumentAvailable(
        context: Context,
        uriValue: String,
        expectedSize: Long,
        directory: Boolean,
    ): Boolean {
        return try {
            val uri = Uri.parse(uriValue)
            val projection = arrayOf(
                DocumentsContract.Document.COLUMN_MIME_TYPE,
                DocumentsContract.Document.COLUMN_SIZE,
            )
            context.contentResolver.query(uri, projection, null, null, null)?.use { cursor ->
                if (!cursor.moveToFirst()) return false
                val mimeIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_MIME_TYPE)
                val mimeType = if (mimeIndex >= 0 && !cursor.isNull(mimeIndex)) {
                    cursor.getString(mimeIndex)
                } else {
                    null
                }
                val isDirectory = mimeType == DocumentsContract.Document.MIME_TYPE_DIR
                if (directory) return isDirectory
                if (isDirectory) return false

                val sizeIndex = cursor.getColumnIndex(DocumentsContract.Document.COLUMN_SIZE)
                if (
                    sizeIndex >= 0 &&
                    !cursor.isNull(sizeIndex) &&
                    cursor.getLong(sizeIndex) == expectedSize
                ) {
                    return true
                }
            } ?: return false

            context.contentResolver.openFileDescriptor(uri, "r")?.use { descriptor ->
                descriptor.statSize < 0 || descriptor.statSize == expectedSize
            } ?: false
        } catch (_: Throwable) {
            false
        }
    }

    /** Opens one persisted SAF document for Rust's streaming upload. */
    fun openRemoteDownloadSource(context: Context, uriValue: String): Int {
        return try {
            val descriptor = requireNotNull(
                context.contentResolver.openFileDescriptor(Uri.parse(uriValue), "r"),
            ) { "source descriptor unavailable" }
            val fd = descriptor.detachFd()
            descriptor.close()
            fd
        } catch (error: Throwable) {
            Log.e(FILE_ACTION_TAG, "open remote download source failed", error)
            -1
        }
    }

    /** Opens the system package installer; Android still requires explicit user confirmation. */
    fun openPackageInstaller(context: Context, path: String): String {
        val file = File(path)
        if (!file.isFile) return fileActionResult("missing", "update APK does not exist")

        return try {
            val uri = FileProvider.getUriForFile(
                context,
                "${context.packageName}.fileprovider",
                file,
            )
            launchUriAction(
                context,
                uri,
                file.name,
                SafArchiveExtractor.APK_MIME_TYPE,
                useChooser = false,
            )
        } catch (error: Throwable) {
            Log.e(TAG, "open package installer failed", error)
            fileActionResult("failed", error.message.orEmpty())
        }
    }

    /** Defers deletion until a directory extraction worker can no longer write to the tree. */
    private fun requestRemoteDownloadCleanup(context: Context, sink: RemoteDownloadSink) {
        sink.canceled.set(true)
        sink.cleanupRequested.set(true)
        if (sink.workerCompleted == null || sink.workerCompleted.count == 0L) {
            deleteRemoteDownloadSink(context, sink)
        }
    }

    private fun deleteRemoteDownloadSink(context: Context, sink: RemoteDownloadSink) {
        if (!sink.cleanupStarted.compareAndSet(false, true)) return
        try {
            DocumentsContract.deleteDocument(context.contentResolver, sink.uri)
        } catch (_: FileNotFoundException) {
            // The provider already removed the temporary document.
        } catch (error: Throwable) {
            Log.w(FILE_ACTION_TAG, "delete partial remote download failed", error)
        }
    }

    private fun launchUriAction(
        context: Context,
        uri: Uri,
        displayName: String,
        mimeType: String,
        useChooser: Boolean,
    ): String {
        val result = AtomicReference(fileActionResult("failed"))
        val completed = CountDownLatch(1)
        Handler(Looper.getMainLooper()).post {
            try {
                val viewIntent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, mimeType)
                    clipData = ClipData.newRawUri(displayName, uri)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                val targetContext = EcoPasteBridge.getCurrentActivity() ?: context
                val launchIntent = if (useChooser) {
                    Intent.createChooser(viewIntent, null).apply {
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                } else {
                    viewIntent
                }
                if (targetContext !is Activity) {
                    launchIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                targetContext.startActivity(launchIntent)
                result.set(fileActionResult("success"))
            } catch (error: ActivityNotFoundException) {
                result.set(fileActionResult("unavailable", error.message.orEmpty()))
            } catch (error: Throwable) {
                Log.e(FILE_ACTION_TAG, "launch URI action failed", error)
                result.set(fileActionResult("failed", error.message.orEmpty()))
            } finally {
                completed.countDown()
            }
        }
        if (!completed.await(10, TimeUnit.SECONDS)) {
            return fileActionResult("failed", "file opener launch timed out")
        }
        return result.get()
    }

    private fun remoteDownloadTargetResult(
        status: String,
        uri: String = "",
        message: String = "",
    ): String {
        return JSONObject().apply {
            put("status", status)
            put("uri", uri)
            put("message", message)
        }.toString()
    }

    private fun remoteDownloadSinkResult(
        status: String,
        fd: Int = -1,
        token: String = "",
        message: String = "",
    ): String {
        return JSONObject().apply {
            put("status", status)
            put("fd", fd)
            put("token", token)
            put("message", message)
        }.toString()
    }

    private fun fileActionResult(
        status: String,
        message: String = "",
        uri: String = "",
    ): String {
        return JSONObject().apply {
            put("status", status)
            put("message", message)
            put("uri", uri)
        }.toString()
    }
}
