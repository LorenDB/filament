package dev.lorendb.filamentmail

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.database.MatrixCursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import java.io.File
import java.io.FileNotFoundException

/**
 * Read-only [ContentProvider] that exposes cached attachments and downloads
 * inside [Context.getCacheDir] / [Context.getFilesDir] to external viewer apps
 * via `content://` URIs with temporary `FLAG_GRANT_READ_URI_PERMISSION`.
 */
class AttachmentFileProvider : ContentProvider() {
    override fun onCreate(): Boolean = true

    override fun getType(uri: Uri): String {
        val file = resolveFile(uri) ?: return "application/octet-stream"
        return mimeTypeForFile(file)
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?,
    ): Cursor? {
        val file = resolveFile(uri) ?: return null
        val cols = projection ?: arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        val cursor = MatrixCursor(cols, 1)
        val row = arrayOfNulls<Any>(cols.size)
        for (i in cols.indices) {
            row[i] = when (cols[i]) {
                OpenableColumns.DISPLAY_NAME -> file.name
                OpenableColumns.SIZE -> file.length()
                else -> null
            }
        }
        cursor.addRow(row)
        return cursor
    }

    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        if (mode != "r") {
            throw SecurityException("AttachmentFileProvider is read-only")
        }
        val file = resolveFile(uri) ?: throw FileNotFoundException("Invalid attachment URI: $uri")
        if (!file.isFile) {
            throw FileNotFoundException("Attachment file not found: $uri")
        }
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun insert(uri: Uri, values: ContentValues?): Uri? {
        throw UnsupportedOperationException("Read-only provider")
    }

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int {
        throw UnsupportedOperationException("Read-only provider")
    }

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?,
    ): Int {
        throw UnsupportedOperationException("Read-only provider")
    }

    private fun resolveFile(uri: Uri): File? {
        val ctx = context ?: return null
        val segments = uri.pathSegments
        if (segments.size < 2) return null
        val rootDir = when (segments[0]) {
            ROOT_CACHE -> ctx.cacheDir
            ROOT_FILES -> ctx.filesDir
            else -> return null
        }
        var current = rootDir
        for (i in 1 until segments.size) {
            current = File(current, segments[i])
        }
        return try {
            val rootCanonical = rootDir.canonicalPath
            val fileCanonical = current.canonicalFile
            val prefix = if (rootCanonical.endsWith(File.separator)) {
                rootCanonical
            } else {
                rootCanonical + File.separator
            }
            if (fileCanonical.path.startsWith(prefix)) fileCanonical else null
        } catch (_: Throwable) {
            null
        }
    }

    companion object {
        const val AUTHORITY = "dev.lorendb.filamentmail.files"
        private const val ROOT_CACHE = "cache"
        private const val ROOT_FILES = "files"

        fun uriForFile(context: Context, file: File): Uri? {
            return try {
                val target = file.canonicalPath
                val roots = listOf(
                    ROOT_CACHE to context.cacheDir.canonicalPath,
                    ROOT_FILES to context.filesDir.canonicalPath,
                )
                for ((rootName, rootPath) in roots) {
                    val prefix = if (rootPath.endsWith(File.separator)) {
                        rootPath
                    } else {
                        rootPath + File.separator
                    }
                    if (target.startsWith(prefix)) {
                        val rel = target.substring(prefix.length)
                        val builder = Uri.Builder()
                            .scheme("content")
                            .authority(AUTHORITY)
                            .appendPath(rootName)
                        for (seg in rel.split(File.separatorChar)) {
                            if (seg.isNotEmpty()) {
                                builder.appendPath(seg)
                            }
                        }
                        return builder.build()
                    }
                }
                null
            } catch (_: Throwable) {
                null
            }
        }

        fun mimeTypeForFile(file: File): String {
            val ext = file.extension.lowercase()
            if (ext.isEmpty()) return "application/octet-stream"
            val fromMap = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
            if (!fromMap.isNullOrBlank()) return fromMap
            return when (ext) {
                "pdf" -> "application/pdf"
                "eml" -> "message/rfc822"
                "md", "txt", "log", "rs", "toml", "yaml", "yml" -> "text/plain"
                "csv" -> "text/csv"
                "json" -> "application/json"
                "xml" -> "application/xml"
                "html", "htm" -> "text/html"
                "png" -> "image/png"
                "jpg", "jpeg" -> "image/jpeg"
                "gif" -> "image/gif"
                "webp" -> "image/webp"
                "svg" -> "image/svg+xml"
                "zip" -> "application/zip"
                else -> "application/octet-stream"
            }
        }
    }
}
