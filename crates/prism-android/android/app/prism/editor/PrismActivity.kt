package app.prism.editor

import android.content.Intent
import android.os.Bundle
import dev.rune.RuneActivity

/** Rune's activity plus Prism's media bridge ([PrismMedia]) for the photo library. */
class PrismActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        // The app's state is built inside `super.onCreate` (Rune's view), and it already asks
        // the bridge for the files folder and the photos: load the library and attach first.
        System.loadLibrary(nativeLibraryName())
        PrismMedia.attach(this)
        super.onCreate(savedInstanceState)
    }

    override fun onResume() {
        super.onResume()
        PrismMedia.resumed()
    }

    /** The export folder picker answers through [PrismMedia]; everything else is Rune's. */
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
