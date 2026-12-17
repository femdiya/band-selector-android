package io.github.femdiya.bandselector

import android.content.Intent
import android.os.Binder
import android.os.IBinder
import android.os.Parcel
import com.topjohnwu.superuser.ipc.RootService

class OemFallbackRootService : RootService() {
    companion object {
        const val TX_PROBE_MTK_SERVICE = IBinder.FIRST_CALL_TRANSACTION
        const val TX_SEND_ATCI = IBinder.FIRST_CALL_TRANSACTION + 1
    }

    private val binder = object : Binder() {
        override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
            return when (code) {
                TX_PROBE_MTK_SERVICE -> {
                    val slot = data.readInt()
                    val probeResult = probeMtkRadioModem(slot)
                    reply?.writeNoException()
                    reply?.writeInt(if (probeResult.first) 1 else 0)
                    reply?.writeString(probeResult.second)
                    true
                }

                TX_SEND_ATCI -> {
                    val slot = data.readInt()
                    val atCmd = data.readString() ?: ""
                    val res = sendAtciBestEffort(slot, atCmd)
                    reply?.writeNoException()
                    reply?.writeInt(if (res.first) 1 else 0)
                    reply?.writeString(res.second)
                    true
                }

                else -> super.onTransact(code, data, reply, flags)
            }
        }
    }

    override fun onBind(intent: Intent): IBinder = binder

    private fun getServiceBinder(name: String): IBinder? {
        return try {
            val sm = Class.forName("android.os.ServiceManager")
            val getService = sm.getMethod("getService", String::class.java)
            getService.invoke(null, name) as? IBinder
        } catch (_: Exception) {
            null
        }
    }

    private fun probeMtkRadioModem(slot: Int): Pair<Boolean, String> {
        val serviceName = "vendor.mediatek.hardware.mtkradioex.modem.IMtkRadioExModem/slot${slot + 1}"
        val remote = getServiceBinder(serviceName)
            ?: return false to "Binder service '$serviceName' not registered."
        val descriptor = try {
            remote.interfaceDescriptor ?: "unknown"
        } catch (e: Exception) {
            "err:${e.message}"
        }
        return true to "Found $serviceName (descriptor=$descriptor)"
    }

    private fun sendAtciBestEffort(slot: Int, atCmd: String): Pair<Boolean, String> {
        val serviceName = "vendor.mediatek.hardware.mtkradioex.modem.IMtkRadioExModem/slot${slot + 1}"
        val remote = getServiceBinder(serviceName)
            ?: return false to "Binder service '$serviceName' unavailable for sendAtciRequest"

        // MediaTek IMtkRadioExModem::sendAtciRequest uses AIDL asynchronous response callbacks
        // whose transaction code and HIDL/AIDL signature vary per HyperOS/MTK vendor build.
        // We probe availability cleanly and return an actionable diagnostic if raw sockets are closed.
        val descriptor = remote.interfaceDescriptor ?: ""
        return false to "Service '$serviceName' ($descriptor) requires device-calibrated IMtkRadioExModem callback AIDL; cmd=$atCmd"
    }
}
