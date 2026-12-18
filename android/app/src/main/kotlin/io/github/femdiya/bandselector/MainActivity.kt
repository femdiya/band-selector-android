package io.github.femdiya.bandselector

import android.Manifest
import android.os.Bundle
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import io.flutter.embedding.android.FlutterFragmentActivity
import io.flutter.embedding.engine.FlutterEngine

class MainActivity : FlutterFragmentActivity() {
    private var rootBridge: RootDaemonBridge? = null
    private var oemBridge: OemFallbackBridge? = null
    private var telemetry: TelephonyTelemetry? = null
    private var exportChannel: LogExportChannel? = null
    private var createDocumentLauncher: ActivityResultLauncher<String>? = null
    private var phonePermissionLauncher: ActivityResultLauncher<String>? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        createDocumentLauncher = registerForActivityResult(
            ActivityResultContracts.CreateDocument("text/plain"),
        ) { uri ->
            exportChannel?.onDocumentCreated(uri)
        }
        phonePermissionLauncher = registerForActivityResult(
            ActivityResultContracts.RequestPermission(),
        ) { granted ->
            telemetry?.onPhonePermissionResult(granted)
        }
        super.onCreate(savedInstanceState)
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val messenger = flutterEngine.dartExecutor.binaryMessenger

        rootBridge = RootDaemonBridge(this, messenger)
        oemBridge = OemFallbackBridge(this, messenger)
        telemetry = TelephonyTelemetry(this, messenger) {
            phonePermissionLauncher?.launch(Manifest.permission.READ_PHONE_STATE)
                ?: throw IllegalStateException("Permission launcher unavailable")
        }
        exportChannel = LogExportChannel(this, messenger) { suggestedName ->
            createDocumentLauncher?.launch(suggestedName)
                ?: throw IllegalStateException("SAF launcher unavailable")
        }
    }

    override fun onDestroy() {
        telemetry?.dispose()
        rootBridge?.dispose()
        oemBridge?.dispose()
        super.onDestroy()
    }
}
