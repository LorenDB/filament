package dev.lorendb.filamentmail

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.OpenableColumns
import android.system.Os
import android.util.Log
import android.view.Choreographer
import android.view.HapticFeedbackConstants
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.inputmethod.InputMethodManager
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.atomic.AtomicBoolean

class MainActivity : Activity() {
    private lateinit var surfaceView: FilamentSurfaceView
    private lateinit var secrets: FilamentSecrets
    private val vsyncPending = AtomicBoolean(false)
    private var backCallback: Any? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        configureStorageEnvironment()
        configureDnsEnvironment()
        secrets = FilamentSecrets(applicationContext)

        surfaceView = FilamentSurfaceView(this)
        setContentView(surfaceView)

        configureEdgeToEdge()
        installInsetsListener()
        installBackHandler()

        val demoMode = intent?.getBooleanExtra("demo", false) == true
        val darkMode = isSystemDarkMode(resources.configuration)
        NativeBridge.nativeInit(this, demoMode, darkMode)
    }

    override fun onResume() {
        super.onResume()
        configureDnsEnvironment()
        NativeBridge.nativeAppLifecycle(true)
    }

    override fun onPause() {
        NativeBridge.nativeAppLifecycle(false)
        super.onPause()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val dark = isSystemDarkMode(newConfig)
        updateSystemBarAppearance(dark)
        NativeBridge.nativeAppearanceChanged(dark)
    }

    @Deprecated("Deprecated in API 33; kept for API 28-32")
    override fun onBackPressed() {
        NativeBridge.nativeBackPressed()
    }

    override fun onDestroy() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            (backCallback as? OnBackInvokedCallback)?.let {
                onBackInvokedDispatcher.unregisterOnBackInvokedCallback(it)
            }
        }
        super.onDestroy()
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_PICK_FILES) {
            if (resultCode != RESULT_OK || data == null) {
                NativeBridge.nativeFilesPicked(null)
                return
            }
            val uris = mutableListOf<Uri>()
            data.clipData?.let { clip ->
                for (i in 0 until clip.itemCount) {
                    clip.getItemAt(i)?.uri?.let { uris.add(it) }
                }
            } ?: data.data?.let { uris.add(it) }

            val copied = uris.mapNotNull { copyPickedUriToCache(it) }
            NativeBridge.nativeFilesPicked(if (copied.isEmpty()) null else copied.toTypedArray())
        }
    }

    // --- Methods invoked from Rust via JNI ---

    @Suppress("unused")
    fun openUrl(url: String) {
        runOnUiThread {
            if (url.startsWith("/") || url.startsWith("file://")) {
                openLocalFile(url)
                return@runOnUiThread
            }
            try {
                val uri = Uri.parse(url)
                val intent = Intent(Intent.ACTION_VIEW, uri).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                startActivity(intent)
            } catch (err: Throwable) {
                Log.e("FilamentMail", "openUrl failed for $url", err)
            }
        }
    }

    private fun openLocalFile(target: String) {
        try {
            val file = if (target.startsWith("file://")) {
                val path = Uri.parse(target).path ?: return
                File(path)
            } else {
                File(target)
            }
            if (!file.isFile) {
                Log.e("FilamentMail", "openLocalFile: missing file $target")
                return
            }
            val contentUri = AttachmentFileProvider.uriForFile(this, file)
            if (contentUri == null) {
                Log.e("FilamentMail", "openLocalFile: file outside shared roots: $target")
                return
            }
            val mime = AttachmentFileProvider.mimeTypeForFile(file)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(contentUri, mime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
                clipData = ClipData.newRawUri(file.name, contentUri)
            }
            try {
                startActivity(intent)
            } catch (_: ActivityNotFoundException) {
                val fallback = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(contentUri, "*/*")
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    clipData = ClipData.newRawUri(file.name, contentUri)
                }
                val chooser = Intent.createChooser(fallback, file.name).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                startActivity(chooser)
            }
        } catch (err: Throwable) {
            Log.e("FilamentMail", "openLocalFile failed for $target", err)
        }
    }

    @Suppress("unused")
    fun writeClipboard(text: String) {
        runOnUiThread {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return@runOnUiThread
            cm.setPrimaryClip(ClipData.newPlainText("Filament Mail", text))
        }
    }

    @Suppress("unused")
    fun readClipboard(): String? {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return null
        val clip = cm.primaryClip ?: return null
        if (clip.itemCount == 0) return null
        return clip.getItemAt(0)?.coerceToText(this)?.toString()
    }

    @Suppress("unused")
    fun setSoftKeyboardVisible(visible: Boolean) {
        runOnUiThread {
            val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
                ?: return@runOnUiThread
            if (visible) {
                surfaceView.requestFocus()
                imm.showSoftInput(surfaceView, InputMethodManager.SHOW_IMPLICIT)
            } else {
                imm.hideSoftInputFromWindow(surfaceView.windowToken, 0)
            }
        }
    }

    @Suppress("unused")
    fun setSystemBarsDark(dark: Boolean) {
        runOnUiThread {
            updateSystemBarAppearance(dark)
        }
    }

    @Suppress("unused")
    fun requestVsync() {
        if (!vsyncPending.compareAndSet(false, true)) return
        runOnUiThread {
            Choreographer.getInstance().postFrameCallback {
                vsyncPending.set(false)
                NativeBridge.nativeVsync()
            }
        }
    }

    @Suppress("unused")
    fun moveToBackground() {
        runOnUiThread {
            moveTaskToBack(true)
        }
    }

    @Suppress("unused")
    fun performHapticFeedback() {
        runOnUiThread {
            surfaceView.performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
        }
    }

    @Suppress("unused")
    fun openFilePicker(multiple: Boolean) {
        runOnUiThread {
            try {
                val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = "*/*"
                    putExtra(Intent.EXTRA_ALLOW_MULTIPLE, multiple)
                }
                @Suppress("DEPRECATION")
                startActivityForResult(intent, REQ_PICK_FILES)
            } catch (_: Throwable) {
                NativeBridge.nativeFilesPicked(null)
            }
        }
    }

    @Suppress("unused")
    fun storeSecret(key: String, value: String): Boolean = secrets.store(key, value)

    @Suppress("unused")
    fun loadSecret(key: String): String? = secrets.load(key)

    @Suppress("unused")
    fun deleteSecret(key: String) = secrets.delete(key)

    // --- Internal helpers ---

    private fun configureStorageEnvironment() {
        val base = filesDir.absolutePath
        val configDir = File(filesDir, "config").apply { mkdirs() }.absolutePath
        val dataDir = File(filesDir, "data").apply { mkdirs() }.absolutePath
        val stateDir = File(filesDir, "state").apply { mkdirs() }.absolutePath
        val downloadsDir = File(filesDir, "downloads").apply { mkdirs() }.absolutePath
        val cache = cacheDir.absolutePath

        Os.setenv("HOME", base, true)
        Os.setenv("XDG_CONFIG_HOME", configDir, true)
        Os.setenv("XDG_DATA_HOME", dataDir, true)
        Os.setenv("XDG_STATE_HOME", stateDir, true)
        Os.setenv("XDG_CACHE_HOME", cache, true)
        Os.setenv("XDG_DOWNLOAD_DIR", downloadsDir, true)
    }

    private fun configureDnsEnvironment() {
        try {
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager ?: return
            val active = cm.activeNetwork ?: return
            val props = cm.getLinkProperties(active) ?: return
            val servers = props.dnsServers.mapNotNull { it.hostAddress }.filter { it.isNotBlank() }
            if (servers.isNotEmpty()) {
                Os.setenv("FILAMENT_DNS_SERVERS", servers.joinToString(","), true)
            }
        } catch (err: Throwable) {
            Log.w("FilamentMail", "configureDnsEnvironment failed", err)
        }
    }

    private fun configureEdgeToEdge() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false)
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = (
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                    or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                    or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                )
        }
        updateSystemBarAppearance(isSystemDarkMode(resources.configuration))
    }

    private fun updateSystemBarAppearance(dark: Boolean) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val ctrl = window.insetsController ?: return
            val flags = if (dark) {
                0
            } else {
                WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                    WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS
            }
            ctrl.setSystemBarsAppearance(
                flags,
                WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS or
                    WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS,
            )
        }
    }

    private fun installInsetsListener() {
        surfaceView.setOnApplyWindowInsetsListener { view, insets ->
            val density = view.resources.displayMetrics.density.coerceAtLeast(0.5f)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                val bars = insets.getInsets(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout(),
                )
                val ime = insets.getInsets(WindowInsets.Type.ime())
                NativeBridge.nativeInsetsChanged(
                    bars.top / density,
                    bars.bottom / density,
                    bars.left / density,
                    bars.right / density,
                    ime.bottom / density,
                )
            } else {
                @Suppress("DEPRECATION")
                NativeBridge.nativeInsetsChanged(
                    insets.systemWindowInsetTop / density,
                    insets.systemWindowInsetBottom / density,
                    insets.systemWindowInsetLeft / density,
                    insets.systemWindowInsetRight / density,
                    0f,
                )
            }
            insets
        }
        surfaceView.requestApplyInsets()
    }

    private fun installBackHandler() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val cb = OnBackInvokedCallback {
                NativeBridge.nativeBackPressed()
            }
            backCallback = cb
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                cb,
            )
        }
    }

    private fun isSystemDarkMode(config: Configuration): Boolean {
        return (config.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
    }

    private fun copyPickedUriToCache(uri: Uri): String? {
        return try {
            val name = queryDisplayName(uri) ?: "attachment-${System.currentTimeMillis()}"
            val safeName = name.replace(Regex("[/\\\\]"), "_")
            val dir = File(cacheDir, "picked").apply { mkdirs() }
            val outFile = File(dir, safeName)
            contentResolver.openInputStream(uri)?.use { input ->
                FileOutputStream(outFile).use { output ->
                    input.copyTo(output)
                }
            } ?: return null
            outFile.absolutePath
        } catch (_: Throwable) {
            null
        }
    }

    private fun queryDisplayName(uri: Uri): String? {
        return try {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                ?.use { cursor ->
                    if (cursor.moveToFirst()) cursor.getString(0) else null
                }
        } catch (_: Throwable) {
            null
        }
    }

    companion object {
        private const val REQ_PICK_FILES = 1001
    }
}
