package io.github.femdiya.bandselector

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.telephony.SubscriptionManager
import android.telephony.TelephonyManager
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

class TelephonyTelemetry(
    private val activity: Activity,
    messenger: BinaryMessenger,
    private val launchPhonePermission: () -> Unit,
) : MethodChannel.MethodCallHandler {

    private companion object {
        const val PREFS_NAME = "band_selector_prefs"
        const val KEY_PHONE_PROMPTED = "phone_permission_prompted"
        const val KEY_PHONE_BANNER_DISMISSED = "phone_permission_banner_dismissed"
    }

    private val channel = MethodChannel(messenger, "io.github.femdiya.bandselector/telemetry")
    private val prefs = activity.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    @Volatile
    private var pendingPermissionResult: MethodChannel.Result? = null

    init {
        channel.setMethodCallHandler(this)
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "getSimSlots" -> result.success(readSimSlots())
            "getTelephonyEnvironment" -> result.success(readTelephonyEnvironment())
            "getPhonePermissionStatus" -> result.success(phonePermissionStatusMap())
            "requestPhonePermission" -> handleRequestPhonePermission(result)
            "dismissPhonePermissionBanner" -> {
                prefs.edit().putBoolean(KEY_PHONE_BANNER_DISMISSED, true).apply()
                result.success(null)
            }
            "openAppSettings" -> {
                try {
                    val intent = Intent(
                        Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.fromParts("package", activity.packageName, null),
                    )
                    activity.startActivity(intent)
                    result.success(true)
                } catch (e: Exception) {
                    result.error("SETTINGS_FAILED", e.message ?: "Unable to open app settings", null)
                }
            }
            else -> result.notImplemented()
        }
    }

    fun onPhonePermissionResult(granted: Boolean) {
        prefs.edit().putBoolean(KEY_PHONE_PROMPTED, true).apply()
        val result = pendingPermissionResult
        pendingPermissionResult = null
        result?.success(phonePermissionStatusMap())
    }

    fun dispose() {
        channel.setMethodCallHandler(null)
        pendingPermissionResult = null
    }

    private fun hasPhonePermission(): Boolean = ContextCompat.checkSelfPermission(
        activity,
        Manifest.permission.READ_PHONE_STATE,
    ) == PackageManager.PERMISSION_GRANTED

    private fun phonePermissionStatusMap(): Map<String, Any> {
        val granted = hasPhonePermission()
        val prompted = prefs.getBoolean(KEY_PHONE_PROMPTED, false)
        val permanentlyDenied = !granted &&
            prompted &&
            !ActivityCompat.shouldShowRequestPermissionRationale(
                activity,
                Manifest.permission.READ_PHONE_STATE,
            )
        return mapOf(
            "granted" to granted,
            "prompted" to prompted,
            "permanentlyDenied" to permanentlyDenied,
            "bannerDismissed" to prefs.getBoolean(KEY_PHONE_BANNER_DISMISSED, false),
        )
    }

    private fun handleRequestPhonePermission(result: MethodChannel.Result) {
        if (hasPhonePermission()) {
            result.success(phonePermissionStatusMap())
            return
        }
        if (pendingPermissionResult != null) {
            result.error("PERMISSION_BUSY", "Another permission request is active", null)
            return
        }
        pendingPermissionResult = result
        try {
            launchPhonePermission()
        } catch (e: Exception) {
            pendingPermissionResult = null
            result.error("PERMISSION_FAILED", e.message ?: "Unable to request Phone permission", null)
        }
    }

    private fun activeModemCount(tm: TelephonyManager): Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            tm.activeModemCount
        } else {
            @Suppress("DEPRECATION")
            tm.phoneCount
        }

    private fun readTelephonyEnvironment(): Map<String, Any?> {
        val out = LinkedHashMap<String, Any?>()
        val hasPhone = hasPhonePermission()

        out["hasReadPhoneState"] = hasPhone
        out["airplaneModeOn"] = try {
            Settings.Global.getInt(activity.contentResolver, Settings.Global.AIRPLANE_MODE_ON, 0) != 0
        } catch (_: Exception) {
            false
        }
        out["defaultDataSubId"] = SubscriptionManager.getDefaultDataSubscriptionId()
        out["defaultVoiceSubId"] = SubscriptionManager.getDefaultVoiceSubscriptionId()
        out["defaultSmsSubId"] = SubscriptionManager.getDefaultSmsSubscriptionId()

        val tm = activity.getSystemService(TelephonyManager::class.java) ?: return out
        out["phoneType"] = phoneTypeLabel(tm.phoneType)
        val activeModems = activeModemCount(tm)
        val supportedModems = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            tm.supportedModemCount
        } else {
            @Suppress("DEPRECATION")
            tm.phoneCount
        }
        out["activeModemCount"] = activeModems
        out["supportedModemCount"] = supportedModems

        val simStates = LinkedHashMap<String, String>()
        for (slot in 0 until activeModems.coerceIn(0, 4)) {
            simStates["sim${slot + 1}"] = simStateLabel(tm.getSimState(slot))
        }
        out["simStates"] = simStates
        out["simOperator"] = tm.simOperator.orEmpty()
        out["simOperatorName"] = tm.simOperatorName.orEmpty()
        out["networkOperator"] = tm.networkOperator.orEmpty()
        out["networkOperatorName"] = tm.networkOperatorName.orEmpty()

        if (hasPhone) {
            @SuppressLint("MissingPermission")
            val dataType = try {
                networkTypeLabel(tm.dataNetworkType)
            } catch (_: SecurityException) {
                "permission_denied"
            }
            @SuppressLint("MissingPermission")
            val voiceType = try {
                networkTypeLabel(tm.voiceNetworkType)
            } catch (_: SecurityException) {
                "permission_denied"
            }
            out["dataNetworkType"] = dataType
            out["voiceNetworkType"] = voiceType
        } else {
            out["dataNetworkType"] = "permission_denied"
            out["voiceNetworkType"] = "permission_denied"
        }
        return out
    }

    private fun readSimSlots(): List<Map<String, Any?>> {
        if (!hasPhonePermission()) {
            return readBasicSimSlots()
        }
        return try {
            val sm = activity.getSystemService(SubscriptionManager::class.java) ?: return emptyList()
            val list = sm.activeSubscriptionInfoList ?: return emptyList()
            list.sortedBy { it.simSlotIndex }.map { info ->
                // Never read or return ICCID / phone number into logs or UI state.
                val mcc = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    info.mccString ?: ""
                } else {
                    ""
                }
                val mnc = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    info.mncString ?: ""
                } else {
                    ""
                }
                mapOf(
                    "slot" to info.simSlotIndex,
                    "subscriptionId" to info.subscriptionId,
                    "displayName" to (info.displayName?.toString() ?: "SIM ${info.simSlotIndex + 1}"),
                    "carrierName" to (info.carrierName?.toString() ?: ""),
                    "mcc" to mcc,
                    "mnc" to mnc,
                )
            }
        } catch (_: SecurityException) {
            readBasicSimSlots()
        }
    }

    private fun readBasicSimSlots(): List<Map<String, Any?>> {
        val tm = activity.getSystemService(TelephonyManager::class.java) ?: return emptyList()
        val count = activeModemCount(tm).coerceIn(0, 4)
        val out = ArrayList<Map<String, Any?>>()
        for (slot in 0 until count) {
            val state = tm.getSimState(slot)
            if (state != TelephonyManager.SIM_STATE_ABSENT &&
                state != TelephonyManager.SIM_STATE_UNKNOWN
            ) {
                out.add(
                    mapOf(
                        "slot" to slot,
                        "subscriptionId" to -1,
                        "displayName" to "",
                        "carrierName" to "",
                        "mcc" to "",
                        "mnc" to "",
                    ),
                )
            }
        }
        return out
    }

    private fun phoneTypeLabel(type: Int): String = when (type) {
        TelephonyManager.PHONE_TYPE_NONE -> "NONE"
        TelephonyManager.PHONE_TYPE_GSM -> "GSM"
        TelephonyManager.PHONE_TYPE_CDMA -> "CDMA"
        TelephonyManager.PHONE_TYPE_SIP -> "SIP"
        else -> "UNKNOWN($type)"
    }

    private fun simStateLabel(state: Int): String = when (state) {
        TelephonyManager.SIM_STATE_ABSENT -> "ABSENT"
        TelephonyManager.SIM_STATE_PIN_REQUIRED -> "PIN_REQUIRED"
        TelephonyManager.SIM_STATE_PUK_REQUIRED -> "PUK_REQUIRED"
        TelephonyManager.SIM_STATE_NETWORK_LOCKED -> "NETWORK_LOCKED"
        TelephonyManager.SIM_STATE_READY -> "READY"
        TelephonyManager.SIM_STATE_NOT_READY -> "NOT_READY"
        TelephonyManager.SIM_STATE_PERM_DISABLED -> "PERM_DISABLED"
        TelephonyManager.SIM_STATE_CARD_IO_ERROR -> "CARD_IO_ERROR"
        TelephonyManager.SIM_STATE_CARD_RESTRICTED -> "CARD_RESTRICTED"
        else -> "UNKNOWN"
    }

    private fun networkTypeLabel(type: Int): String = when (type) {
        TelephonyManager.NETWORK_TYPE_UNKNOWN -> "UNKNOWN"
        TelephonyManager.NETWORK_TYPE_GPRS -> "GPRS"
        TelephonyManager.NETWORK_TYPE_EDGE -> "EDGE"
        TelephonyManager.NETWORK_TYPE_UMTS -> "UMTS"
        TelephonyManager.NETWORK_TYPE_HSDPA -> "HSDPA"
        TelephonyManager.NETWORK_TYPE_HSUPA -> "HSUPA"
        TelephonyManager.NETWORK_TYPE_HSPA -> "HSPA"
        TelephonyManager.NETWORK_TYPE_HSPAP -> "HSPA+"
        TelephonyManager.NETWORK_TYPE_LTE -> "LTE"
        TelephonyManager.NETWORK_TYPE_NR -> "NR"
        TelephonyManager.NETWORK_TYPE_IWLAN -> "IWLAN"
        else -> "TYPE_$type"
    }
}
