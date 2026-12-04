package com.ayangweb.eco_paste

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.webkit.MimeTypeMap
import java.io.File
import java.io.InputStream
import java.util.Locale
import java.util.UUID
import java.util.concurrent.atomic.AtomicBoolean
import java.util.zip.ZipInputStream

/** SAF archive extraction, naming, MIME detection, and temporary APK staging helpers. */
internal object SafArchiveExtractor {
    const val APK_MIME_TYPE = "application/vnd.android.package-archive"

    fun clearStagedApkCache(context: Context) {
        File(context.cacheDir, "open-apk").deleteRecursively()
    }

    fun isApkFile(name: String, mimeType: String?): Boolean {
        return mimeType == APK_MIME_TYPE || name.endsWith(".apk", ignoreCase = true)
    }

    fun stageApkFromUri(context: Context, uri: Uri, displayName: String): File? {
        val cacheRoot = File(context.cacheDir, "open-apk").apply { mkdirs() }
        cacheRoot.listFiles()?.forEach { existing ->
            existing.deleteRecursively()
        }
        val baseName = safeRemoteName(displayName).let { name ->
            if (name.endsWith(".apk", ignoreCase = true)) name else "$name.apk"
        }
        val partFile = File(cacheRoot, "$baseName.part")
        val targetFile = File(cacheRoot, baseName)
        context.contentResolver.openInputStream(uri)?.use { input ->
            partFile.outputStream().use { output ->
                input.copyTo(output)
            }
        } ?: return null
        if (!partFile.renameTo(targetFile)) {
            partFile.copyTo(targetFile, overwrite = true)
            partFile.delete()
        }
        return targetFile
    }

    fun mimeType(file: File): String {
        val extension = file.extension.lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
            ?: "application/octet-stream"
    }

    fun mimeType(fileName: String): String {
        val extension = fileName.substringAfterLast('.', "").lowercase()
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension)
            ?: "application/octet-stream"
    }

    fun safeRemoteName(value: String): String {
        val sanitized = value.map { character ->
            if (character.isISOControl() || character == '/' || character == '\\') '_' else character
        }.joinToString("").trim().trimEnd('.')
        return sanitized.ifEmpty { "download" }
    }

    /** Matches desktop download behavior by preserving existing entries and numbering duplicates. */
    fun nonConflictingRemoteName(
        context: Context,
        parentUri: Uri,
        requestedName: String,
    ): String {
        val childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(
            parentUri,
            DocumentsContract.getDocumentId(parentUri),
        )
        val existingNames = mutableSetOf<String>()
        context.contentResolver.query(
            childrenUri,
            arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
            null,
            null,
            null,
        )?.use { cursor ->
            val nameColumn = cursor.getColumnIndexOrThrow(
                DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            )
            while (cursor.moveToNext()) {
                existingNames += cursor.getString(nameColumn).lowercase(Locale.ROOT)
            }
        }
        if (requestedName.lowercase(Locale.ROOT) !in existingNames) return requestedName

        val extensionIndex = requestedName.lastIndexOf('.').takeIf { index ->
            index > 0 && index < requestedName.lastIndex
        }
        val stem = extensionIndex?.let { requestedName.substring(0, it) } ?: requestedName
        val extension = extensionIndex?.let { requestedName.substring(it) }.orEmpty()
        for (index in 1..999) {
            val candidate = "$stem ($index)$extension"
            if (candidate.lowercase(Locale.ROOT) !in existingNames) return candidate
        }
        return "$stem-${UUID.randomUUID().toString().take(8)}$extension"
    }

    fun extractArchiveToTree(
        context: Context,
        input: InputStream,
        root: Uri,
        canceled: AtomicBoolean,
    ) {
        val directories = mutableMapOf("" to root)
        val created = mutableSetOf<String>()
        ZipInputStream(input.buffered()).use { archive ->
            while (true) {
                check(!canceled.get()) { "transfer canceled" }
                val entry = archive.nextEntry ?: break
                val normalized = entry.name.replace('\\', '/')
                val segments = normalized.split('/').filter { it.isNotEmpty() }
                require(
                    segments.isNotEmpty() && segments.none { it == "." || it == ".." },
                ) { "directory archive contains an unsafe path" }
                var parentPath = ""
                var parentUri = root
                val directoryCount = if (entry.isDirectory) segments.size else segments.size - 1
                for (index in 0 until directoryCount) {
                    check(!canceled.get()) { "transfer canceled" }
                    val segment = safeRemoteName(segments[index])
                    val path = if (parentPath.isEmpty()) segment else "$parentPath/$segment"
                    parentUri = directories.getOrPut(path) {
                        requireNotNull(
                            DocumentsContract.createDocument(
                                context.contentResolver,
                                parentUri,
                                DocumentsContract.Document.MIME_TYPE_DIR,
                                segment,
                            ),
                        ) { "unable to create destination directory" }
                    }
                    parentPath = path
                }
                if (!entry.isDirectory) {
                    check(!canceled.get()) { "transfer canceled" }
                    val name = safeRemoteName(segments.last())
                    val path = if (parentPath.isEmpty()) name else "$parentPath/$name"
                    require(created.add(path)) { "directory archive contains duplicate entries" }
                    val fileUri = requireNotNull(
                        DocumentsContract.createDocument(
                            context.contentResolver,
                            parentUri,
                            mimeType(name),
                            name,
                        ),
                    ) { "unable to create destination file" }
                    context.contentResolver.openOutputStream(fileUri, "w").use { output ->
                        requireNotNull(output) { "destination stream unavailable" }
                        val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                        while (true) {
                            check(!canceled.get()) { "transfer canceled" }
                            val read = archive.read(buffer)
                            if (read < 0) break
                            output.write(buffer, 0, read)
                        }
                    }
                }
                archive.closeEntry()
            }
        }
    }
}
