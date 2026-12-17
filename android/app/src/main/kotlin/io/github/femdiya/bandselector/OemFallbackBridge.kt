package io.github.femdiya.bandselector

import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.Parcel
import com.topjohnwu.superuser.Shell
import com.topjohnwu.superuser.ipc.RootService
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

class OemFallbackBridge(
    private val context: Context,
    messenger: BinaryMessenger,
) : MethodChannel.MethodCallHandler {

    private val channel = MethodChannel(messenger, "io.github.femdiya.bandselector/oem")
    private val mainHandler = Handler(Looper.getMainLooper())
    private val executor: ExecutorService = Executors.newSingleThreadExecutor()

    @Volatile
    private var remoteBinder: IBinder? = null

    @Volatile
    private var connection: ServiceConnection? = null

    init {
        channel.setMethodCallHandler(this)
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "probeMtkModemService" -> {
                val slot = call.argument<Int>("slot") ?: 0
                executor.execute {
                    try {
                        val binder = ensureBound()
                        val data = Parcel.obtain()
                        val reply = Parcel.obtain()
                        try {
                            data.writeInt(slot)
                            binder.transact(OemFallbackRootService.TX_PROBE_MTK_SERVICE, data, reply, 0)
                            reply.readException()
                            val ok = reply.readInt() == 1
                            val msg = reply.readString() ?: ""
                            mainHandler.post {
                                result.success(mapOf("ok" to ok, "message" to msg))
                            }
                        } finally {
                            data.recycle()
                            reply.recycle()
                        }
                    } catch (e: Exception) {
                        mainHandler.post {
                            result.error("OEM_PROBE_FAILED", e.message ?: "RootService probe failed", null)
                        }
                    }
                }
            }

            "launchServiceMode" -> {
                val component = call.argument<String>("component")
                    ?: "com.samsung.android.app.telephonyui/.hiddennetworksetting.MainActivity"
                if (!Regex("^[A-Za-z0-9._/$]+$").matches(component)) {
                    result.error("INVALID_COMPONENT", "Unsafe component name", null)
                    return
                }
                executor.execute {
                    val cmdRes = Shell.cmd("am start -n '$component'").exec()
                    mainHandler.post {
                        if (cmdRes.isSuccess) {
                            result.success(true)
                        } else {
                            result.error(
                                "OEM_LAUNCH_FAILED",
                                cmdRes.err.joinToString("\n").ifBlank { "am start failed" },
                                null,
                            )
                        }
                    }
                }
            }

            else -> result.notImplemented()
        }
    }

    private fun ensureBound(): IBinder {
        remoteBinder?.let { if (it.isBinderAlive) return it }
        val future = CompletableFuture<IBinder>()
        val conn = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
                if (service != null) {
                    remoteBinder = service
                    future.complete(service)
                } else {
                    future.completeExceptionally(IllegalStateException("Null RootService binder"))
                }
            }

            override fun onServiceDisconnected(name: ComponentName?) {
                remoteBinder = null
            }
        }
        connection = conn
        mainHandler.post {
            RootService.bind(Intent(context, OemFallbackRootService::class.java), conn)
        }
        return future.get(8, TimeUnit.SECONDS)
    }

    fun dispose() {
        connection?.let { conn ->
            mainHandler.post {
                try {
                    RootService.unbind(conn)
                } catch (_: Exception) {
                }
            }
        }
        connection = null
        remoteBinder = null
        executor.shutdownNow()
    }
}
