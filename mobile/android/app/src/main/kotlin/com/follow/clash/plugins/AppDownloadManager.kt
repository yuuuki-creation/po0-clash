package com.follow.clash.plugins

import android.app.DownloadManager
import android.content.Context
import android.net.Uri
import androidx.core.net.toUri
import java.io.File

internal class AppDownloadManager(
    private val application: Context,
) {
    private val downloadManager: DownloadManager
        get() = requireNotNull(
            application.getSystemService(DownloadManager::class.java),
        )

    // The system download service keeps going while this app is in the
    // background, where its own network access may be cut off.
    fun enqueue(
        url: String,
        destination: File,
        title: String?,
        userAgent: String?,
    ): Long {
        destination.delete()
        val request = DownloadManager.Request(url.toUri())
            .setDestinationUri(Uri.fromFile(destination))
            .setTitle(title)
            .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE)
        userAgent?.let { request.addRequestHeader("User-Agent", it) }
        return downloadManager.enqueue(request)
    }

    fun query(id: Long): Map<String, Any>? {
        val query = DownloadManager.Query().setFilterById(id)
        return downloadManager.query(query)?.use { cursor ->
            if (!cursor.moveToFirst()) {
                return@use null
            }
            fun column(name: String) = cursor.getColumnIndexOrThrow(name)
            mapOf(
                "status" to cursor.getInt(column(DownloadManager.COLUMN_STATUS)),
                "reason" to cursor.getInt(column(DownloadManager.COLUMN_REASON)),
                "received" to cursor.getLong(
                    column(DownloadManager.COLUMN_BYTES_DOWNLOADED_SO_FAR),
                ),
                "total" to cursor.getLong(column(DownloadManager.COLUMN_TOTAL_SIZE_BYTES)),
            )
        }
    }

    // A query only sees the downloads this app started, which are all updates;
    // removing one deletes its file too.
    fun clear() {
        val ids = downloadManager.query(DownloadManager.Query())?.use { cursor ->
            val column = cursor.getColumnIndexOrThrow(DownloadManager.COLUMN_ID)
            buildList { while (cursor.moveToNext()) add(cursor.getLong(column)) }
        }.orEmpty()
        if (ids.isNotEmpty()) {
            downloadManager.remove(*ids.toLongArray())
        }
    }
}
