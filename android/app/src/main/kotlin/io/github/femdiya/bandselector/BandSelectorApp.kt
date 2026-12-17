package io.github.femdiya.bandselector

import android.app.Application
import com.topjohnwu.superuser.Shell

class BandSelectorApp : Application() {
    companion object {
        init {
            Shell.enableVerboseLogging = false
            Shell.setDefaultBuilder(
                Shell.Builder.create()
                    .setFlags(Shell.FLAG_MOUNT_MASTER)
                    .setTimeout(10),
            )
        }
    }
}
