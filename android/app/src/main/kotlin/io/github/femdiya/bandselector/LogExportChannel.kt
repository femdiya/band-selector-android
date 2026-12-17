package io.github.femdiya.bandselector

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import androidx.core.content.FileProvider
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.util.concurrent.Executors

class LogExportChannel(
    private val activity: Activity,
    messenger: BinaryMessenger,
    private val launchCreateDocument: (String) -> Unit,
) : MethodChannel.MethodCallHandler {

    private val channel = MethodChannel(messenger, "io.github.femdiya.bandselector/export")
    private val mainHandler = Handler(Looper.getMainLooper())
    private val executor = Executors.newSingleThreadExecutor()

    @Volatile
    private var pendingSourceFile: File? = null

    @Volatile
    private var pendingResult: MethodChannel.Result? = null

    init {
        channel.setMethodCallHandler(this)
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "saveAsTxt" -> {
                val suggestedName = call.argument<String>("suggestedFileName")
                    ?.takeIf { Regex("^[A-Za-z0-9._-]+\\.txt$").matches(it) }
                    ?: "band_selector_debug.txt"
                val sourcePath = call.argument<String>("sourcePath")
                if (sourcePath.isNullOrBlank()) {
                    result.error("INVALID_PATH", "Missing sourcePath", null)
                    return
                }
                val file = try {
                    resolveAllowedExportFile(sourcePath)
                } catch (e: SecurityException) {
                    result.error("INVALID_PATH", e.message, null)
                    return
                }
                if (!file.exists()) {
                    result.error("FILE_NOT_FOUND", "Export file does not exist", null)
                    return
                }
                if (pendingResult != null) {
                    result.error("EXPORT_BUSY", "Another save dialog is active", null)
                    return
                }
                pendingSourceFile = file
                pendingResult = result
                try {
                    launchCreateDocument(suggestedName)
                } catch (e: Exception) {
                    pendingSourceFile = null
                    pendingResult = null
                    result.error("SAF_FAILED", e.message ?: "Unable to launch Save As picker", null)
                }
            }

            "shareTxt" -> {
                val sourcePath = call.argument<String>("sourcePath")
                if (sourcePath.isNullOrBlank()) {
                    result.error("INVALID_PATH", "Missing sourcePath", null)
                    return
                }
                val file = try {
                    resolveAllowedExportFile(sourcePath)
                } catch (e: SecurityException) {
                    result.error("INVALID_PATH", e.message, null)
                    return
                }
                if (!file.exists()) {
                    result.error("FILE_NOT_FOUND", "Export file does not exist", null)
                    return
                }
                val uri = FileProvider.getUriForFile(
                    activity,
                    "${activity.packageName}.fileprovider",
                    file,
                )
                val shareIntent = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_STREAM, uri)
                    putExtra(Intent.EXTRA_SUBJECT, "Band Selector Debug Logs")
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                activity.startActivity(Intent.createChooser(shareIntent, "Share Debug Logs"))
                result.success(true)
            }

            else -> result.notImplemented()
        }
    }

    fun onDocumentCreated(uri: Uri?) {
        val result = pendingResult
        val file = pendingSourceFile
        pendingResult = null
        pendingSourceFile = null
        if (result == null) return

        if (uri == null || file == null) {
            result.success(false)
            return
        }

        executor.execute {
            try {
                activity.contentResolver.openOutputStream(uri)?.use { out ->
                    file.inputStream().use { input ->
                        input.copyTo(out)
                    }
                    out.flush()
                } ?: throw IllegalStateException("ContentResolver returned null output stream")
                mainHandler.post { result.success(true) }
            } catch (e: Exception) {
                mainHandler.post {
                    result.error("SAF_WRITE_FAILED", e.message ?: "Failed writing .txt file", null)
                }
            }
        }
    }

    private fun resolveAllowedExportFile(rawPath: String): File {
        val canonical = File(rawPath).canonicalFile
        val exportsRoot = File(activity.cacheDir, "exports").canonicalFile.path + File.separator
        val logsRoot = File(activity.filesDir, "logs").canonicalFile.path + File.separator
        val path = canonical.path
        if (!path.startsWith(exportsRoot) && !path.startsWith(logsRoot)) {
            throw SecurityException("Access outside app export/log directories is blocked")
        }
        return canonical
    }
}
