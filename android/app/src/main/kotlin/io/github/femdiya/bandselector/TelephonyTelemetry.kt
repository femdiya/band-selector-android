package io.github.femdiya.bandselector

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.telephony.CellInfoLte
import android.telephony.CellInfoNr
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
            "getCellInfoBands" -> {
                val subId = call.argument<Int>("subscriptionId")
                    ?: SubscriptionManager.getDefaultDataSubscriptionId()
                result.success(readCellInfoBands(subId))
            }
            else -> result.notImplemented()
        }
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
                            for (b in cell.cellIdentity.bands) {
                                out.add(
                                    mapOf(
                                        "rat" to "lte",
                                        "band_key" to "b$b",
                                        "code" to "B$b",
                                        "role" to "primary",
                                    ),
                                )
                            }
                        }
                    }
                    else -> {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && cell is CellInfoNr) {
                            val id = cell.cellIdentity as? android.telephony.CellIdentityNr
                            if (id != null) {
                                for (b in id.bands) {
                                    out.add(
                                        mapOf(
                                            "rat" to "nr",
                                            "band_key" to "n$b",
                                            "code" to "n$b",
                                            "role" to "primary",
                                        ),
                                    )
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
}
