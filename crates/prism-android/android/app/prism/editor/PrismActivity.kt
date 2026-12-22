package app.prism.editor

import android.content.Intent
import android.os.Bundle
import dev.rune.RuneActivity

class PrismActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        loadLibraryAndAttachMediaBridge()
        super.onCreate(savedInstanceState)
    }

    private fun loadLibraryAndAttachMediaBridge() {
        System.loadLibrary(nativeLibraryName())
        PrismMedia.attach(this)
        PrismMedia.watchImages(applicationContext)
    }

    override fun onResume() {
        super.onResume()
        PrismMedia.resumed()
    }

    override fun onTrimMemory(level: Int) {
        super.onTrimMemory(level)
        PrismMedia.recordTrimMemory(level)
        PrismMedia.memoryRanLow()
    }

    @Deprecated("Superseded by onTrimMemory on the platform")
    override fun onLowMemory() {
        super.onLowMemory()
        PrismMedia.memoryRanLow()
    }

    @Deprecated("Activity result API of the platform")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (!PrismMedia.onActivityResult(requestCode, resultCode, data)) {
            super.onActivityResult(requestCode, resultCode, data)
        }
    }

    override fun onDestroy() {
        PrismMedia.detach(this)
        super.onDestroy()
    }
}
