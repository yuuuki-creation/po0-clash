package com.follow.clash.plugins

import android.app.Activity
import android.app.UiModeManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.net.ConnectivityManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.core.view.OnApplyWindowInsetsListener
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import com.follow.clash.SystemCaStore
import com.follow.clash.VpnConsentRequest
import com.follow.clash.common.Components
import com.follow.clash.common.GlobalState
import com.follow.clash.common.registerReceiverCompat
import com.follow.clash.getPackageIconPath
import com.follow.clash.getPackageLabel
import com.follow.clash.packages.PackageResolver
import com.follow.clash.showToast
import com.google.gson.Gson
import io.flutter.embedding.engine.plugins.FlutterPlugin
import io.flutter.embedding.engine.plugins.activity.ActivityAware
import io.flutter.embedding.engine.plugins.activity.ActivityPluginBinding
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import io.flutter.plugin.common.MethodChannel.Result
import io.flutter.plugin.common.PluginRegistry
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import java.io.File

class AppPlugin : FlutterPlugin, MethodChannel.MethodCallHandler, ActivityAware {

    private var activity: Activity? = null

    private var activityBinding: ActivityPluginBinding? = null

    private lateinit var channel: MethodChannel

    private var networkWatcher: DefaultNetworkWatcher? = null

    private lateinit var flutterAssets: FlutterPlugin.FlutterAssets

    private lateinit var scope: CoroutineScope

    private val gson = Gson()

    private val mainHandler = Handler(Looper.getMainLooper())

    private val packageResolver by lazy {
        PackageResolver(
            GlobalState.application.packageManager,
            GlobalState.application.packageName,
        )
    }

    private val downloads by lazy { AppDownloadManager(GlobalState.application) }

    private val installer by lazy {
        AppPackageInstaller(
            application = GlobalState.application,
            scope = { scope },
            currentActivity = { activity },
            onMainThread = ::onMainThread,
        )
    }

    private val permissions by lazy {
        AppPermissionBridge(
            application = GlobalState.application,
            packageResolver = { packageResolver },
            currentActivity = { activity },
            onMainThread = ::onMainThread,
        )
    }

    private val systemActions by lazy {
        AppSystemActions(
            application = GlobalState.application,
            currentActivity = { activity },
        )
    }

    private val activityResultListener =
        PluginRegistry.ActivityResultListener { requestCode, resultCode, data ->
            permissions.onActivityResult(requestCode, resultCode, data)
        }

    private val permissionsResultListener =
        PluginRegistry.RequestPermissionsResultListener { requestCode, perms, grantResults ->
            permissions.onRequestPermissionsResult(requestCode, perms, grantResults)
        }

    private var packageChangeContext: Context? = null

    private val packageChangeReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent == null || intent.data?.schemeSpecificPart == GlobalState.application.packageName) {
                return
            }
            val addedByUpdate = intent.action == Intent.ACTION_PACKAGE_ADDED &&
                intent.getBooleanExtra(Intent.EXTRA_REPLACING, false)
            if (addedByUpdate) {
                return
            }
            packageResolver.invalidate()
            channel.invokeMethod("packagesChanged", null)
        }
    }

    // Some boxes skip the leanback feature but still run the television UI mode.
    @Suppress("DEPRECATION")
    private val isTelevision by lazy {
        val application = GlobalState.application
        val packageManager = application.packageManager
        packageManager.hasSystemFeature(PackageManager.FEATURE_TELEVISION) ||
            packageManager.hasSystemFeature(PackageManager.FEATURE_LEANBACK) ||
            application.getSystemService(UiModeManager::class.java)?.currentModeType ==
            Configuration.UI_MODE_TYPE_TELEVISION
    }

    private var floatingIme = false

    // A TV keyboard floats over the app and reports a zero-height IME inset.
    private val imeInsetsListener = OnApplyWindowInsetsListener { view, insets ->
        val ime = WindowInsetsCompat.Type.ime()
        reportFloatingIme(insets.isVisible(ime) && insets.getInsets(ime).bottom == 0)
        ViewCompat.onApplyWindowInsets(view, insets)
    }

    // Plain main-looper post rather than the plugin scope: engine detach cancels
    // the scope, which would drop callbacks whose caller still awaits an answer.
    private fun onMainThread(block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) {
            block()
        } else {
            mainHandler.post(block)
        }
    }

    override fun onMethodCall(call: MethodCall, result: Result) {
        when (call.method) {
            "watchNetwork" -> {
                if (call.arguments == true) networkWatcher?.start() else networkWatcher?.stop()
                result.success(true)
            }

            "getDeviceInfo" -> result.success(
                mapOf("sdkInt" to Build.VERSION.SDK_INT, "isTelevision" to isTelevision),
            )

            "getDeviceNames" -> reply(result) {
                listOfNotNull(
                    Settings.Global.getString(
                        GlobalState.application.contentResolver,
                        Settings.Global.DEVICE_NAME,
                    ),
                    Build.MODEL,
                )
            }

            "moveTaskToBack" -> {
                activity?.moveTaskToBack(true)
                result.success(true)
            }

            "updateExcludeFromRecents" -> {
                systemActions.updateExcludeFromRecents(call.argument<Boolean>("value"))
                result.success(true)
            }

            "initShortcuts" -> {
                val labels = parseShortcutLabels(call.arguments)
                if (labels == null) {
                    result.error(
                        "INVALID_ARGUMENT",
                        "Shortcut labels must map every quick action to a string",
                        null,
                    )
                } else {
                    systemActions.initShortcuts(labels)
                    result.success(true)
                }
            }

            "getPackages" -> reply(result) { gson.toJson(packageResolver.installedPackages) }
            "getChinaPackageNames" -> reply(result) { gson.toJson(packageResolver.getChinaPackageNames()) }
            "isInstalledAppsPermissionGranted" -> reply(result) { packageResolver.hasInstalledAppsPermission() }
            "requestInstalledAppsPermission" ->
                permissions.requestInstalledAppsPermission { granted -> result.success(granted) }
            "requestLocalNetworkPermission" ->
                permissions.requestLocalNetworkPermission { granted -> result.success(granted) }
            "getPackageIcon" -> reply(result) {
                GlobalState.application.packageManager.getPackageIconPath(
                    call.argument<String>("packageName") ?: "",
                )
            }

            "getPackageLabel" -> reply(result) {
                GlobalState.application.packageManager.getPackageLabel(
                    call.argument<String>("packageName") ?: "",
                )
            }

            "tip" -> {
                GlobalState.application.showToast(call.argument<String>("message"))
                result.success(true)
            }

            "isBootRestoreEnabled" -> reply(result) { systemActions.bootRestoreEnabled }
            "setBootRestore" -> reply(result) {
                systemActions.bootRestoreEnabled = call.argument<Boolean>("enabled") == true
                true
            }

            "openAppSettings" -> result.success(systemActions.openAppSettings())
            "getLastExitInfo" -> reply(result) { GlobalState.lastExitInfo() }
            "locateCaCertificate" -> reply(result) {
                SystemCaStore.locate(requireNotNull(call.argument<ByteArray>("der")))
            }
            "installCaCertificateWithRoot" -> reply(result) {
                SystemCaStore.install(
                    GlobalState.application,
                    requireNotNull(call.argument<ByteArray>("der")),
                )
            }
            "hasRootAccess" -> reply(result) { SystemCaStore.hasRootAccess(GlobalState.application) }
            "removeCaCertificateWithRoot" -> reply(result) {
                SystemCaStore.remove(
                    GlobalState.application,
                    requireNotNull(call.argument<ByteArray>("der")),
                )
            }
            "installCaCertificate" -> reply(result) {
                systemActions.installCaCertificate(
                    requireNotNull(call.argument<ByteArray>("der")),
                    requireNotNull(call.argument<String>("name")),
                    requireNotNull(call.argument<String>("fileName")),
                )
            }
            "openCertificateSettings" -> {
                val userCredentials = call.argument<Boolean>("userCredentials") == true
                onMainThread { result.success(systemActions.openCertificateSettings(userCredentials)) }
            }

            "extractAsset" -> reply(result) {
                systemActions.extractAsset(
                    flutterAssets,
                    requireNotNull(call.argument<String>("asset")),
                    requireNotNull(call.argument<String>("path")),
                )
                true
            }

            "enqueueDownload" -> reply(result) {
                downloads.enqueue(
                    requireNotNull(call.argument<String>("url")),
                    File(requireNotNull(call.argument<String>("path"))),
                    call.argument<String>("title"),
                    call.argument<String>("userAgent"),
                )
            }
            "queryDownload" -> reply(result) {
                downloads.query(requireNotNull(call.argument<Number>("id")).toLong())
            }
            "clearDownloads" -> reply(result) {
                downloads.clear()
                true
            }
            "canRequestPackageInstalls" -> result.success(systemActions.canRequestPackageInstalls())
            "openInstallPermissionSettings" -> result.success(systemActions.openInstallPermissionSettings())
            "installPackage" -> {
                val path = call.argument<String>("path")
                if (path == null) {
                    result.error("INVALID_ARGUMENT", "installPackage needs a path", null)
                } else {
                    installer.install(File(path)) { status -> result.success(status) }
                }
            }

            else -> result.notImplemented()
        }
    }

    // A throw inside the plugin scope has no handler and ends the process;
    // the Dart caller gets a PlatformException to handle instead.
    private fun reply(result: Result, block: suspend () -> Any?) {
        scope.launch(Dispatchers.IO) {
            try {
                result.success(block())
            } catch (error: Exception) {
                GlobalState.log("Platform call failed: $error")
                result.error("PLATFORM_ERROR", error.toString(), null)
            }
        }
    }

    fun requestNotificationPermission(callback: (Boolean) -> Unit) =
        permissions.requestNotificationPermission(callback)

    fun requestLocalNetworkPermission(callback: (Boolean) -> Unit) =
        permissions.requestLocalNetworkPermission(callback)

    internal fun prepareVpn(request: VpnConsentRequest) = permissions.prepareVpn(request)

    override fun onAttachedToEngine(flutterPluginBinding: FlutterPlugin.FlutterPluginBinding) {
        scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        channel =
            MethodChannel(flutterPluginBinding.binaryMessenger, "${Components.PACKAGE_NAME}/app")
        channel.setMethodCallHandler(this)
        flutterAssets = flutterPluginBinding.flutterAssets
        watchPackageChanges(flutterPluginBinding.applicationContext)
        networkWatcher = flutterPluginBinding.applicationContext
            .getSystemService(ConnectivityManager::class.java)
            ?.let { connectivity ->
                DefaultNetworkWatcher(connectivity) { state ->
                    channel.invokeMethod("networkChanged", state)
                }
            }
        installer.register(flutterPluginBinding.applicationContext)
    }

    private fun watchPackageChanges(context: Context) {
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_PACKAGE_ADDED)
            addAction(Intent.ACTION_PACKAGE_REPLACED)
            addAction(Intent.ACTION_PACKAGE_FULLY_REMOVED)
            addDataScheme("package")
        }
        context.registerReceiverCompat(packageChangeReceiver, filter)
        packageChangeContext = context
    }

    override fun onDetachedFromEngine(binding: FlutterPlugin.FlutterPluginBinding) {
        networkWatcher?.stop()
        networkWatcher = null
        packageChangeContext?.unregisterReceiver(packageChangeReceiver)
        packageChangeContext = null
        installer.unregister(binding.applicationContext)
        channel.setMethodCallHandler(null)
        scope.cancel()
        permissions.cancelAll()
    }

    override fun onAttachedToActivity(binding: ActivityPluginBinding) {
        attachToActivity(binding)
    }

    private fun attachToActivity(binding: ActivityPluginBinding) {
        detachFromActivity()
        activityBinding = binding
        activity = binding.activity
        binding.addActivityResultListener(activityResultListener)
        binding.addRequestPermissionsResultListener(permissionsResultListener)
        if (isTelevision) {
            ViewCompat.setOnApplyWindowInsetsListener(
                binding.activity.window.decorView,
                imeInsetsListener,
            )
        }
    }

    private fun detachFromActivity() {
        if (isTelevision) {
            activity?.window?.decorView?.let {
                ViewCompat.setOnApplyWindowInsetsListener(it, null)
            }
            reportFloatingIme(false)
        }
        activity = null
        val binding = activityBinding ?: return
        activityBinding = null
        binding.removeActivityResultListener(activityResultListener)
        binding.removeRequestPermissionsResultListener(permissionsResultListener)
    }

    private fun reportFloatingIme(floating: Boolean) {
        if (floating == floatingIme) {
            return
        }
        floatingIme = floating
        channel.invokeMethod("floatingImeChanged", floating)
    }

    override fun onDetachedFromActivityForConfigChanges() {
        detachFromActivity()
    }

    override fun onReattachedToActivityForConfigChanges(binding: ActivityPluginBinding) {
        attachToActivity(binding)
    }

    override fun onDetachedFromActivity() {
        channel.invokeMethod("exit", null)
        permissions.cancelAll()
        detachFromActivity()
    }
}
