package io.github.femdiya.bandselector

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.telephony.CellIdentityNr
import android.telephony.CellInfo
import android.telephony.CellInfoLte
import android.telephony.CellInfoNr
import android.telephony.CellSignalStrengthNr
import android.telephony.SubscriptionManager
import android.telephony.TelephonyManager
import androidx.core.content.ContextCompat
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel

class TelephonyTelemetry(
    private val context: Context,
    messenger: BinaryMessenger,
) : MethodChannel.MethodCallHandler {

    private val channel = MethodChannel(messenger, "io.github.femdiya.bandselector/telemetry")

    init {
        channel.setMethodCallHandler(this)
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "getSimSlots" -> result.success(readSimSlots())
            "getTelephonyEnvironment" -> result.success(readTelephonyEnvironment())
            "getCellInfoBands" -> {
                val subId = call.argument<Int>("subscriptionId")
                    ?: SubscriptionManager.getDefaultDataSubscriptionId()
                result.success(readCellInfoBands(subId))
            }
            else -> result.notImplemented()
        }
    }

    private fun readTelephonyEnvironment(): Map<String, Any?> {
        val out = LinkedHashMap<String, Any?>()
        val hasPhone = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.READ_PHONE_STATE,
        ) == PackageManager.PERMISSION_GRANTED
        val hasFine = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.ACCESS_FINE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED

        out["hasReadPhoneState"] = hasPhone
        out["hasFineLocation"] = hasFine
        out["airplaneModeOn"] = try {
            Settings.Global.getInt(context.contentResolver, Settings.Global.AIRPLANE_MODE_ON, 0) != 0
        } catch (_: Exception) {
            false
        }
        out["defaultDataSubId"] = SubscriptionManager.getDefaultDataSubscriptionId()
        out["defaultVoiceSubId"] = SubscriptionManager.getDefaultVoiceSubscriptionId()
        out["defaultSmsSubId"] = SubscriptionManager.getDefaultSmsSubscriptionId()

        val tm = context.getSystemService(TelephonyManager::class.java) ?: return out
        out["phoneType"] = phoneTypeLabel(tm.phoneType)
        val activeModems = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            tm.activeModemCount
        } else {
            @Suppress("DEPRECATION")
            tm.phoneCount
        }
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
        val granted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.READ_PHONE_STATE,
        ) == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            return emptyList()
        }
        return try {
            val sm = context.getSystemService(SubscriptionManager::class.java) ?: return emptyList()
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
            emptyList()
        }
    }

    private fun readCellInfoBands(subscriptionId: Int): List<Map<String, Any?>> {
        val fineGranted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.ACCESS_FINE_LOCATION,
        ) == PackageManager.PERMISSION_GRANTED
        val phoneGranted = ContextCompat.checkSelfPermission(
            context,
            Manifest.permission.READ_PHONE_STATE,
        ) == PackageManager.PERMISSION_GRANTED
        if (!fineGranted || !phoneGranted) {
            return emptyList()
        }

        return try {
            val baseTm = context.getSystemService(TelephonyManager::class.java) ?: return emptyList()
            val tm = if (subscriptionId != SubscriptionManager.INVALID_SUBSCRIPTION_ID) {
                baseTm.createForSubscriptionId(subscriptionId)
            } else {
                baseTm
            }
            val cells = tm.allCellInfo ?: return emptyList()
            val out = ArrayList<Map<String, Any?>>()
            for (cell in cells) {
                if (!cell.isRegistered) continue
                when (cell) {
                    is CellInfoLte -> {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                            val id = cell.cellIdentity
                            val sig = cell.cellSignalStrength
                            val arfcn = id.earfcn.takeIf { it != CellInfo.UNAVAILABLE && it >= 0 }
                            val pci = id.pci.takeIf { it in 0..503 }
                            val bw = id.bandwidth.takeIf { it != CellInfo.UNAVAILABLE && it > 0 }
                            val rsrp = sig.rsrp.takeIf { it != CellInfo.UNAVAILABLE && it in -160..-20 }
                            val rsrq = sig.rsrq.takeIf { it != CellInfo.UNAVAILABLE && it in -40..5 }
                            val sinr = sig.rssnr.takeIf { it != CellInfo.UNAVAILABLE && it in -30..50 }
                            for (b in id.bands) {
                                val entry = LinkedHashMap<String, Any?>()
                                entry["rat"] = "lte"
                                entry["band_key"] = "b$b"
                                entry["code"] = "B$b"
                                entry["role"] = "primary"
                                if (arfcn != null) entry["arfcn"] = arfcn
                                if (pci != null) entry["pci"] = pci
                                if (bw != null) entry["bandwidth_khz"] = bw
                                if (rsrp != null) entry["rsrp_dbm"] = rsrp
                                if (rsrq != null) entry["rsrq_db"] = rsrq
                                if (sinr != null) entry["sinr_db"] = sinr
                                out.add(entry)
                            }
                        }
                    }
                    else -> {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && cell is CellInfoNr) {
                            val id = cell.cellIdentity as? CellIdentityNr
                            val sig = cell.cellSignalStrength as? CellSignalStrengthNr
                            if (id != null) {
                                val arfcn = id.nrarfcn.takeIf { it != CellInfo.UNAVAILABLE && it >= 0 }
                                val pci = id.pci.takeIf { it in 0..1007 }
                                val rsrp = sig?.ssRsrp?.takeIf { it != CellInfo.UNAVAILABLE && it in -160..-20 }
                                val rsrq = sig?.ssRsrq?.takeIf { it != CellInfo.UNAVAILABLE && it in -40..5 }
                                val sinr = sig?.ssSinr?.takeIf { it != CellInfo.UNAVAILABLE && it in -30..50 }
                                for (b in id.bands) {
                                    val entry = LinkedHashMap<String, Any?>()
                                    entry["rat"] = "nr"
                                    entry["band_key"] = "n$b"
                                    entry["code"] = "n$b"
                                    entry["role"] = "primary"
                                    if (arfcn != null) entry["arfcn"] = arfcn
                                    if (pci != null) entry["pci"] = pci
                                    if (rsrp != null) entry["rsrp_dbm"] = rsrp
                                    if (rsrq != null) entry["rsrq_db"] = rsrq
                                    if (sinr != null) entry["sinr_db"] = sinr
                                    out.add(entry)
                                }
                            }
                        }
                    }
                }
            }
            out
        } catch (_: SecurityException) {
            emptyList()
        }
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
