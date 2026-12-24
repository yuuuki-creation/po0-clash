package com.follow.clash.plugins

import android.app.Activity
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageInstaller
import android.os.Build
import androidx.core.content.IntentCompat
import com.follow.clash.common.Components
import com.follow.clash.common.GlobalState
import com.follow.clash.common.PendingCallback
import com.follow.clash.common.registerReceiverCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import java.io.File

internal class AppPackageInstaller(
    private val application: Context,
    private val scope: () -> CoroutineScope,
    private val currentActivity: () -> Activity?,
    private val onMainThread: (() -> Unit) -> Unit,
) {
    private val installPackageCallback = PendingCallback<Int>()

    @Volatile
    private var activeInstallSessionId: Int? = null

    private val installStatusReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent == null) {
                return
            }
            val sessionId = intent.getIntExtra(PackageInstaller.EXTRA_SESSION_ID, -1)
            if (sessionId == -1 || sessionId != activeInstallSessionId) {
                return
            }
            val status = intent.getIntExtra(
                PackageInstaller.EXTRA_STATUS,
                PackageInstaller.STATUS_FAILURE,
            )
            if (status == PackageInstaller.STATUS_PENDING_USER_ACTION) {
                confirmInstall(intent)
                return
            }
            activeInstallSessionId = null
            if (status != PackageInstaller.STATUS_SUCCESS) {
                val message = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE)
                GlobalState.log("Package install ended with $status: $message")
            }
            installPackageCallback.resolve(status)
        }
    }

    fun register(context: Context) {
        context.registerReceiverCompat(
            installStatusReceiver,
            IntentFilter(INSTALL_STATUS_ACTION),
        )
    }

    fun unregister(context: Context) {
        context.unregisterReceiver(installStatusReceiver)
        installPackageCallback.resolve(PackageInstaller.STATUS_FAILURE_ABORTED)
    }

    fun install(apk: File, callback: (Int) -> Unit) {
        installPackageCallback.replace(
            callback,
            supersededValue = PackageInstaller.STATUS_FAILURE_ABORTED,
        )
        scope().launch(Dispatchers.IO) {
            try {
                commitInstallSession(apk)
            } catch (error: Exception) {
                GlobalState.log("Package install failed: $error")
                installPackageCallback.resolve(PackageInstaller.STATUS_FAILURE)
            }
        }
    }

    private fun commitInstallSession(apk: File) {
        val installer = application.packageManager.packageInstaller
        val params = PackageInstaller.SessionParams(
            PackageInstaller.SessionParams.MODE_FULL_INSTALL,
        ).apply { setAppPackageName(application.packageName) }
        val sessionId = installer.createSession(params)
        activeInstallSessionId = sessionId
        try {
            installer.openSession(sessionId).use { session ->
                apk.inputStream().use { input ->
                    session.openWrite(apk.name, 0, apk.length()).use { output ->
                        input.copyTo(output, 1 shl 16)
                        session.fsync(output)
                    }
                }
                session.commit(installStatusIntent(sessionId).intentSender)
            }
        } catch (error: Exception) {
            if (activeInstallSessionId == sessionId) {
                activeInstallSessionId = null
            }
            runCatching { installer.abandonSession(sessionId) }
            throw error
        }
    }

    private fun installStatusIntent(sessionId: Int): PendingIntent {
        val intent = Intent(INSTALL_STATUS_ACTION).setPackage(application.packageName)
        // The installer writes the status into the intent's extras.
        val mutable = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            PendingIntent.FLAG_MUTABLE
        } else {
            0
        }
        return PendingIntent.getBroadcast(
            application,
            sessionId,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or mutable,
        )
    }

    private fun confirmInstall(intent: Intent) = onMainThread {
        val confirmation = IntentCompat.getParcelableExtra(
            intent,
            Intent.EXTRA_INTENT,
            Intent::class.java,
        )
        if (confirmation == null) {
            activeInstallSessionId = null
            installPackageCallback.resolve(PackageInstaller.STATUS_FAILURE)
            return@onMainThread
        }
        confirmation.flags = confirmation.flags and URI_GRANT_FLAGS.inv()
        val activity = currentActivity()
        if (activity != null) {
            activity.startActivity(confirmation)
        } else {
            application.startActivity(
                confirmation.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
        }
    }

    internal companion object {
        const val INSTALL_STATUS_ACTION = "${Components.PACKAGE_NAME}.action.INSTALL_STATUS"
        const val URI_GRANT_FLAGS =
            Intent.FLAG_GRANT_READ_URI_PERMISSION or
                Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION or
                Intent.FLAG_GRANT_PREFIX_URI_PERMISSION
    }
}
