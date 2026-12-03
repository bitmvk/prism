package app.prism.editor

import android.os.Bundle
import dev.rune.RuneActivity

/** Rune's activity plus Prism's media bridge ([PrismMedia]) for the photo library's picker. */
class PrismActivity : RuneActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        // Rune's view loads the native library here, so the bridge can attach after it.
        super.onCreate(savedInstanceState)
        PrismMedia.attach(this)
    }

    override fun onDestroy() {
        PrismMedia.detach(this)
        super.onDestroy()
    }
}
