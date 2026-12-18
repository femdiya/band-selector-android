package io.github.femdiya.bandselector

import android.Manifest
import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.os.BatteryManager
import android.os.Build
import android.os.PowerManager
import android.os.Process
import android.os.StatFs
import android.os.SystemClock
import android.system.Os
import androidx.core.content.ContextCompat
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.time.Instant
import java.util.Locale
import java.util.TimeZone

/**
 * Collects comprehensive non-PII device, OS/ROM, kernel, hardware, and app metadata.
 * Never reads ANDROID_ID, hardware serials, MAC addresses, IP addresses, or SIM/phone IDs.
 */
object DeviceEnvironment {

    private val allowlistedProps = setOf(
        "ro.mi.os.version.name",
        "ro.mi.os.version.incremental",
        "ro.miui.ui.version.name",
        "ro.miui.ui.version.code",
        "ro.build.version.oneui",
        "ro.build.version.oplusrom",
        "ro.lineage.version",
        "ro.boot.slot_suffix",
        "ro.boot.verifiedbootstate",
        "ro.boot.flash.locked",
        "ro.boot.vbmeta.device_state",
        "ro.crypto.state",
        "ro.treble.enabled",
        "ro.vndk.version",
        "ro.board.platform",
        "ro.hardware.chipname",
        "ro.product.first_api_level",
        "ro.vendor.api_level",
        "persist.radio.multisim.config",
        "ro.telephony.default_network",
        "gsm.version.ril-impl",
        "gsm.network.type",
        "gsm.sim.state",
    )

    fun collect(context: Context): Map<String, Any?> {
        val out = LinkedHashMap<String, Any?>()
        collectAppInfo(context, out)
        collectBuildInfo(out)
        collectSystemProps(out)
        collectHardwareAndSystem(context, out)
        return out
    }

    private fun collectAppInfo(context: Context, out: MutableMap<String, Any?>) {
        val pm = context.packageManager
        val pkgName = context.packageName
        val appInfo = context.applicationInfo
        out["packageName"] = pkgName
        out["targetSdk"] = appInfo.targetSdkVersion
        out["minSdk"] = appInfo.minSdkVersion
        out["processPid"] = Process.myPid()
        out["processUid"] = Process.myUid()
        out["appSelinuxContext"] = readSmallFile("/proc/self/attr/current") ?: "unknown"
        out["nativeLibraryDir"] = appInfo.nativeLibraryDir

        val banddFile = File(appInfo.nativeLibraryDir, "libbandd.so")
        out["banddExists"] = banddFile.exists()
        out["banddExecutable"] = banddFile.canExecute()
        out["banddSizeBytes"] = if (banddFile.exists()) banddFile.length() else 0L

        try {
            val pkgInfo = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageInfo(pkgName, PackageManager.PackageInfoFlags.of(0L))
            } else {
                @Suppress("DEPRECATION")
                pm.getPackageInfo(pkgName, 0)
            }
            out["versionName"] = pkgInfo.versionName ?: "unknown"
            out["versionCode"] = pkgInfo.longVersionCode
            out["firstInstallTimeUtc"] = Instant.ofEpochMilli(pkgInfo.firstInstallTime).toString()
            out["lastUpdateTimeUtc"] = Instant.ofEpochMilli(pkgInfo.lastUpdateTime).toString()
        } catch (_: Exception) {
            out["versionName"] = "unknown"
            out["versionCode"] = 0L
        }

        out["installerPackage"] = try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                pm.getInstallSourceInfo(pkgName).installingPackageName ?: "unknown"
            } else {
                @Suppress("DEPRECATION")
                pm.getInstallerPackageName(pkgName) ?: "unknown"
            }
        } catch (_: Exception) {
            "unknown"
        }

        val perms = LinkedHashMap<String, Boolean>()
        perms["READ_PHONE_STATE"] = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.READ_PHONE_STATE,
        ) == PackageManager.PERMISSION_GRANTED
        perms["ACCESS_FINE_LOCATION"] = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.ACCESS_FINE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED
        perms["ACCESS_COARSE_LOCATION"] = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.ACCESS_COARSE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED
        out["grantedPermissions"] = perms
    }

    private fun collectBuildInfo(out: MutableMap<String, Any?>) {
        out["manufacturer"] = Build.MANUFACTURER
        out["brand"] = Build.BRAND
        out["model"] = Build.MODEL
        out["device"] = Build.DEVICE
        out["product"] = Build.PRODUCT
        out["board"] = Build.BOARD
        out["hardware"] = Build.HARDWARE
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            out["socManufacturer"] = Build.SOC_MANUFACTURER
            out["socModel"] = Build.SOC_MODEL
            out["sku"] = Build.SKU
            out["odmSku"] = Build.ODM_SKU
        }
        out["supportedAbis"] = Build.SUPPORTED_ABIS.toList()
        out["androidRelease"] = Build.VERSION.RELEASE
        out["sdkInt"] = Build.VERSION.SDK_INT
        out["codename"] = Build.VERSION.CODENAME
        out["securityPatch"] = Build.VERSION.SECURITY_PATCH
        out["incremental"] = Build.VERSION.INCREMENTAL
        out["buildDisplay"] = Build.DISPLAY
        out["fingerprint"] = Build.FINGERPRINT
        out["buildType"] = Build.TYPE
        out["buildTags"] = Build.TAGS
        out["buildId"] = Build.ID
        out["radioVersion"] = Build.getRadioVersion() ?: "unknown"
    }

    private fun collectSystemProps(out: MutableMap<String, Any?>) {
        val props = LinkedHashMap<String, String>()
        try {
            val proc = ProcessBuilder("getprop").start()
            BufferedReader(InputStreamReader(proc.inputStream, Charsets.UTF_8)).use { reader ->
                val regex = Regex("""^\[([^]]+)]\s*:\s*\[(.*)]$""")
                while (true) {
                    val line = reader.readLine() ?: break
                    val match = regex.matchEntire(line.trim()) ?: continue
                    val key = match.groupValues[1]
                    val value = match.groupValues[2].trim()
                    if (key in allowlistedProps && value.isNotEmpty()) {
                        props[key] = value
                    }
                }
            }
            proc.waitFor()
        } catch (_: Exception) {
        }
        out["props"] = props
    }

    private fun collectHardwareAndSystem(context: Context, out: MutableMap<String, Any?>) {
        val uname = try {
            Os.uname()
        } catch (_: Exception) {
            null
        }
        val procVersion = readSmallFile("/proc/version")?.take(240)
        val unameVersion = uname?.let { "${it.sysname} ${it.release} ${it.version} ${it.machine}".trim() }
        out["kernelVersion"] = procVersion ?: unameVersion?.take(240)
        out["kernelRelease"] = uname?.release ?: System.getProperty("os.version")
        out["osArch"] = System.getProperty("os.arch") ?: uname?.machine ?: "unknown"
        out["cpuCores"] = Runtime.getRuntime().availableProcessors()
        out["cpuHardware"] = readCpuHardware()

        try {
            val am = context.getSystemService(ActivityManager::class.java)
            if (am != null) {
                val mi = ActivityManager.MemoryInfo()
                am.getMemoryInfo(mi)
                out["ramTotalMb"] = mi.totalMem / (1024L * 1024L)
                out["ramAvailMb"] = mi.availMem / (1024L * 1024L)
                out["lowMemory"] = mi.lowMemory
            }
        } catch (_: Exception) {
        }

        try {
            val stat = StatFs(context.filesDir.absolutePath)
            out["storageTotalMb"] = stat.totalBytes / (1024L * 1024L)
            out["storageAvailMb"] = stat.availableBytes / (1024L * 1024L)
        } catch (_: Exception) {
        }

        out["uptimeSeconds"] = SystemClock.elapsedRealtime() / 1000L

        try {
            val batteryIntent = context.registerReceiver(
                null,
                IntentFilter(Intent.ACTION_BATTERY_CHANGED),
            )
            if (batteryIntent != null) {
                val level = batteryIntent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                val scale = batteryIntent.getIntExtra(BatteryManager.EXTRA_SCALE, -1)
                if (level >= 0 && scale > 0) {
                    out["batteryPct"] = (level * 100) / scale
                }
                val status = batteryIntent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                out["batteryStatus"] = batteryStatusLabel(status)
                val tempTenths = batteryIntent.getIntExtra(BatteryManager.EXTRA_TEMPERATURE, Int.MIN_VALUE)
                if (tempTenths != Int.MIN_VALUE) {
                    out["batteryTempC"] = tempTenths / 10.0
                }
                val voltage = batteryIntent.getIntExtra(BatteryManager.EXTRA_VOLTAGE, -1)
                if (voltage > 0) {
                    out["batteryVoltageMv"] = voltage
                }
            }
        } catch (_: Exception) {
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            try {
                val pm = context.getSystemService(PowerManager::class.java)
                if (pm != null) {
                    out["thermalStatus"] = thermalStatusLabel(pm.currentThermalStatus)
                }
            } catch (_: Exception) {
            }
        }

        val tz = TimeZone.getDefault()
        out["locale"] = Locale.getDefault().toLanguageTag()
        out["timeZone"] = tz.id
        out["timeZoneOffsetMinutes"] = tz.getOffset(System.currentTimeMillis()) / 60_000
    }

    private fun readSmallFile(path: String): String? = try {
        File(path).readText(Charsets.UTF_8).replace("\u0000", "").trim().takeIf { it.isNotEmpty() }
    } catch (_: Exception) {
        null
    }

    private fun readCpuHardware(): String? = try {
        File("/proc/cpuinfo").useLines { lines ->
            for (line in lines) {
                val lower = line.lowercase(Locale.US)
                if (lower.startsWith("hardware") || lower.startsWith("model name")) {
                    val idx = line.indexOf(':')
                    if (idx >= 0) {
                        val value = line.substring(idx + 1).trim()
                        if (value.isNotEmpty()) return@useLines value
                    }
                }
            }
            null
        }
    } catch (_: Exception) {
        null
    }

    private fun batteryStatusLabel(status: Int): String = when (status) {
        BatteryManager.BATTERY_STATUS_CHARGING -> "CHARGING"
        BatteryManager.BATTERY_STATUS_DISCHARGING -> "DISCHARGING"
        BatteryManager.BATTERY_STATUS_FULL -> "FULL"
        BatteryManager.BATTERY_STATUS_NOT_CHARGING -> "NOT_CHARGING"
        else -> "UNKNOWN"
    }

    private fun thermalStatusLabel(status: Int): String = when (status) {
        PowerManager.THERMAL_STATUS_NONE -> "NONE"
        PowerManager.THERMAL_STATUS_LIGHT -> "LIGHT"
        PowerManager.THERMAL_STATUS_MODERATE -> "MODERATE"
        PowerManager.THERMAL_STATUS_SEVERE -> "SEVERE"
        PowerManager.THERMAL_STATUS_CRITICAL -> "CRITICAL"
        PowerManager.THERMAL_STATUS_EMERGENCY -> "EMERGENCY"
        PowerManager.THERMAL_STATUS_SHUTDOWN -> "SHUTDOWN"
        else -> "UNKNOWN($status)"
    }
}
