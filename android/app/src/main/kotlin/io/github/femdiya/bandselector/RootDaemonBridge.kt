package io.github.femdiya.bandselector

import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import com.topjohnwu.superuser.Shell
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.BufferedWriter
import java.io.File
import java.io.InputStreamReader
import java.io.OutputStreamWriter
import java.security.MessageDigest
import java.time.Instant
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicLong

class RootDaemonBridge(
    private val context: Context,
    messenger: BinaryMessenger,
) : MethodChannel.MethodCallHandler, EventChannel.StreamHandler {

    private val methodChannel = MethodChannel(messenger, "io.github.femdiya.bandselector/daemon")
    private val eventChannel = EventChannel(messenger, "io.github.femdiya.bandselector/events")
    private val mainHandler = Handler(Looper.getMainLooper())
    private val executor: ExecutorService = Executors.newCachedThreadPool()
    private val writeLock = Any()
    private val logLock = Any()
    private val startupLogBuffer = ArrayDeque<Map<String, Any?>>()
    private val requestId = AtomicLong(1)
    private val pending = ConcurrentHashMap<Long, CompletableFuture<Map<String, Any?>>>()

    @Volatile
    private var eventSink: EventChannel.EventSink? = null

    @Volatile
    private var process: Process? = null

    @Volatile
    private var stdinWriter: BufferedWriter? = null

    init {
        methodChannel.setMethodCallHandler(this)
        eventChannel.setStreamHandler(this)
    }

    override fun onListen(arguments: Any?, events: EventChannel.EventSink?) {
        synchronized(logLock) {
            eventSink = events
            if (events != null) {
                while (startupLogBuffer.isNotEmpty()) {
                    events.success(startupLogBuffer.removeFirst())
                }
            }
        }
    }

    override fun onCancel(arguments: Any?) {
        synchronized(logLock) {
            eventSink = null
        }
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "environmentInfo" -> executor.execute {
                val info = DeviceEnvironment.collect(context)
                mainHandler.post { result.success(info) }
            }

            "rootStatus" -> executor.execute {
                val info = queryRootStatus()
                mainHandler.post { result.success(info) }
            }

            "start" -> {
                val mockProfile = call.argument<String>("mockProfile")
                executor.execute {
                    try {
                        val info = startDaemon(mockProfile)
                        mainHandler.post { result.success(info) }
                    } catch (e: Exception) {
                        mainHandler.post {
                            result.error("DAEMON_START_FAILED", e.message ?: "Failed to start bandd", null)
                        }
                    }
                }
            }

            "request" -> {
                @Suppress("UNCHECKED_CAST")
                val payload = call.arguments as? Map<String, Any?>
                if (payload == null) {
                    result.error("INVALID_ARGS", "Expected map payload for daemon request", null)
                    return
                }
                val timeoutMs = ((call.argument<Number>("timeoutMs")?.toLong()) ?: 12_000L)
                    .coerceIn(1_000L, 60_000L)
                executor.execute {
                    try {
                        val resp = sendRequest(payload, timeoutMs)
                        mainHandler.post { result.success(resp) }
                    } catch (e: Exception) {
                        mainHandler.post {
                            result.error("DAEMON_REQUEST_FAILED", e.message ?: "Daemon request failed", null)
                        }
                    }
                }
            }

            "stop" -> executor.execute {
                stopDaemon()
                mainHandler.post { result.success(true) }
            }

            else -> result.notImplemented()
        }
    }

    private fun queryRootStatus(): Map<String, Any?> {
        val shell = Shell.getShell()
        val granted = Shell.isAppGrantedRoot() == true
        var selinux = "unknown"
        var selinuxEnforce = "unknown"
        var rootId = "unknown"
        var manager = "none"
        if (granted) {
            val res = Shell.cmd(
                "id 2>/dev/null || echo unknown",
                "getenforce 2>/dev/null || cat /sys/fs/selinux/enforce 2>/dev/null || echo unknown",
                "if command -v magisk >/dev/null 2>&1; then magisk -v; elif command -v ksud >/dev/null 2>&1; then ksud -V; elif command -v apd >/dev/null 2>&1; then apd -V; elif command -v su >/dev/null 2>&1; then su -v; else echo su; fi",
            ).exec()
            if (res.out.isNotEmpty()) {
                rootId = res.out[0].trim()
                val ctxMatch = Regex("""context=([^\s]+)""").find(rootId)
                selinux = ctxMatch?.groupValues?.get(1) ?: run {
                    val z = Shell.cmd("id -Z 2>/dev/null || cat /proc/self/attr/current 2>/dev/null || echo unknown").exec()
                    z.out.firstOrNull()?.trim()?.ifEmpty { "unknown" } ?: "unknown"
                }
            }
            if (res.out.size > 1) {
                selinuxEnforce = when (res.out[1].trim()) {
                    "1", "Enforcing", "enforcing" -> "Enforcing"
                    "0", "Permissive", "permissive" -> "Permissive"
                    else -> res.out[1].trim().ifEmpty { "unknown" }
                }
            }
            if (res.out.size > 2) {
                manager = res.out[2].trim().ifEmpty { "su" }
            }
        }
        emitBridgeLog(
            "DEBUG",
            "Root probe complete",
            mapOf(
                "granted" to granted.toString(),
                "is_root" to shell.isRoot.toString(),
                "manager" to manager,
                "selinux" to selinux,
                "selinux_enforce" to selinuxEnforce,
                "root_id" to rootId,
            ),
        )
        return mapOf(
            "granted" to granted,
            "isRoot" to shell.isRoot,
            "selinux" to selinux,
            "selinuxEnforce" to selinuxEnforce,
            "rootId" to rootId,
            "manager" to manager,
            "deviceId" to computeDeviceOriginId(),
        )
    }

    private fun computeDeviceOriginId(): String {
        val androidId = Settings.Secure.getString(
            context.contentResolver,
            Settings.Secure.ANDROID_ID,
        )?.trim().orEmpty()
        if (androidId.isEmpty()) return ""
        val material = "v1|$androidId|${Build.MANUFACTURER}|${Build.BRAND}|${Build.DEVICE}|${Build.MODEL}|${Build.HARDWARE}"
        val digest = MessageDigest.getInstance("SHA-256").digest(material.toByteArray(Charsets.UTF_8))
        return digest.joinToString("") { "%02x".format(it) }
    }

    private fun startDaemon(mockProfile: String?): Map<String, Any?> {
        stopDaemon()

        val rawNativeLibDir = context.applicationInfo.nativeLibraryDir
            ?.takeIf { it.isNotBlank() }
            ?: throw IllegalStateException("Native library directory unavailable")
        val binFile = validateNativeBinaryFile(
            File(rawNativeLibDir),
            File(rawNativeLibDir, "libbandd.so"),
        )
        if (!isSafeNativeBinaryPath(binFile.path)) {
            throw IllegalStateException("Unsafe native binary path: ${binFile.path}")
        }

        val proc: Process
        val mode: String
        val binSize = binFile.length()
        if (!mockProfile.isNullOrBlank()) {
            if (!Regex("^[a-z0-9_]+$").matches(mockProfile)) {
                throw IllegalArgumentException("Invalid mock profile")
            }
            emitBridgeLog(
                "INFO",
                "Starting bandd in mock mode ($mockProfile)",
                mapOf("binary" to binFile.path, "size_bytes" to binSize.toString()),
            )
            proc = ProcessBuilder(binFile.path, "--mock=$mockProfile").start()
            mode = "mock:$mockProfile"
        } else {
            val shell = Shell.getShell()
            if (Shell.isAppGrantedRoot() != true || !shell.isRoot) {
                throw IllegalStateException("Root access (su) was not granted")
            }
            emitBridgeLog(
                "INFO",
                "Starting isolated root bandd daemon",
                mapOf("binary" to binFile.path, "size_bytes" to binSize.toString()),
            )
            proc = ProcessBuilder("su", "-c", "exec '${binFile.path}'").start()
            mode = "root"
        }

        process = proc
        stdinWriter = BufferedWriter(OutputStreamWriter(proc.outputStream, Charsets.UTF_8))

        executor.execute { readStdoutLoop(proc) }
        executor.execute { readStderrLoop(proc) }

        return mapOf(
            "started" to true,
            "mode" to mode,
            "binaryPath" to binFile.path,
        )
    }

    private fun sendRequest(payload: Map<String, Any?>, timeoutMs: Long): Map<String, Any?> {
        val writer = stdinWriter ?: throw IllegalStateException("Daemon process is not running")
        val id = requestId.getAndIncrement()
        val json = JSONObject(payload)
        json.put("id", id)
        json.remove("timeoutMs")

        val future = CompletableFuture<Map<String, Any?>>()
        pending[id] = future

        try {
            synchronized(writeLock) {
                writer.write(json.toString())
                writer.newLine()
                writer.flush()
            }
            return future.get(timeoutMs, TimeUnit.MILLISECONDS)
        } finally {
            pending.remove(id)
        }
    }

    private fun readStdoutLoop(proc: Process) {
        try {
            BufferedReader(InputStreamReader(proc.inputStream, Charsets.UTF_8)).use { reader ->
                while (true) {
                    val line = reader.readLine() ?: break
                    val trimmed = line.trim()
                    if (trimmed.isEmpty()) continue
                    try {
                        val obj = JSONObject(trimmed)
                        if (obj.optString("event") == "log") {
                            val map = jsonObjectToMap(obj)
                            mainHandler.post { eventSink?.success(map) }
                        } else if (obj.has("id")) {
                            val id = obj.getLong("id")
                            val map = jsonObjectToMap(obj)
                            pending.remove(id)?.complete(map)
                        }
                    } catch (e: Exception) {
                        emitBridgeLog("DEBUG", "Non-JSON daemon stdout line: $trimmed")
                    }
                }
            }
        } catch (e: Exception) {
            emitBridgeLog("DEBUG", "Daemon stdout closed: ${e.message}")
        } finally {
            val exitCode = try {
                if (!proc.isAlive) proc.exitValue().toString() else "alive"
            } catch (_: Exception) {
                "unknown"
            }
            emitBridgeLog(
                "DEBUG",
                "Daemon stdout stream ended",
                mapOf("exit_code" to exitCode),
            )
            val err = IllegalStateException("bandd process closed stdout")
            pending.values.forEach { it.completeExceptionally(err) }
            pending.clear()
        }
    }

    private fun readStderrLoop(proc: Process) {
        try {
            BufferedReader(InputStreamReader(proc.errorStream, Charsets.UTF_8)).use { reader ->
                while (true) {
                    val line = reader.readLine() ?: break
                    if (line.isNotBlank()) {
                        emitBridgeLog("DEBUG", "bandd.stderr: $line")
                    }
                }
            }
        } catch (_: Exception) {
        }
    }

    private fun stopDaemon() {
        val proc = process
        process = null
        val writer = stdinWriter
        stdinWriter = null
        try {
            writer?.close()
        } catch (_: Exception) {
        }
        if (proc != null) {
            try {
                if (!proc.waitFor(1200, TimeUnit.MILLISECONDS)) {
                    proc.destroyForcibly()
                }
            } catch (_: Exception) {
                proc.destroyForcibly()
            }
        }
    }

    fun dispose() {
        stopDaemon()
        executor.shutdownNow()
    }

    private fun emitBridgeLog(
        level: String,
        msg: String,
        fields: Map<String, String>? = null,
    ) {
        val map = LinkedHashMap<String, Any?>()
        map["event"] = "log"
        map["ts"] = Instant.now().toString()
        map["level"] = level
        map["src"] = "android.bridge"
        map["msg"] = msg
        if (!fields.isNullOrEmpty()) {
            map["fields"] = fields
        }
        synchronized(logLock) {
            val sink = eventSink
            if (sink == null) {
                if (startupLogBuffer.size >= 128) {
                    startupLogBuffer.removeFirst()
                }
                startupLogBuffer.addLast(map)
            } else {
                mainHandler.post { sink.success(map) }
            }
        }
    }

    private fun jsonObjectToMap(obj: JSONObject): Map<String, Any?> {
        val out = LinkedHashMap<String, Any?>()
        val keys = obj.keys()
        while (keys.hasNext()) {
            val k = keys.next()
            out[k] = fromJsonValue(obj.get(k))
        }
        return out
    }

    private fun jsonArrayToList(arr: JSONArray): List<Any?> {
        val out = ArrayList<Any?>(arr.length())
        for (i in 0 until arr.length()) {
            out.add(fromJsonValue(arr.get(i)))
        }
        return out
    }

    private fun fromJsonValue(v: Any?): Any? = when (v) {
        JSONObject.NULL -> null
        is JSONObject -> jsonObjectToMap(v)
        is JSONArray -> jsonArrayToList(v)
        else -> v
    }

    internal companion object {
        // Android 11+ package paths include randomized Base64 segments with '~' and '=' (plus '+'/'@'/',' on some ROMs).
        private val SAFE_BINARY_PATH_REGEX = Regex("^[A-Za-z0-9/._~=+@,-]+$")

        internal fun validateNativeBinaryFile(
            nativeLibDir: File,
            binFile: File,
        ): File {
            val canonicalDir = nativeLibDir.canonicalFile
            val canonicalBin = binFile.canonicalFile
            if (canonicalBin.parentFile != canonicalDir || canonicalBin.name != "libbandd.so") {
                throw IllegalStateException("Unexpected native binary location: ${canonicalBin.path}")
            }
            if (!canonicalBin.isFile || !canonicalBin.canExecute()) {
                throw IllegalStateException("bandd binary missing or not executable at ${canonicalBin.path}")
            }
            return canonicalBin
        }

        internal fun isSafeNativeBinaryPath(path: String): Boolean {
            if (!path.startsWith("/") || path.contains("..")) return false
            return SAFE_BINARY_PATH_REGEX.matches(path)
        }
    }
}
