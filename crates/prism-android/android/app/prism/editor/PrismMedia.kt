package app.prism.editor

import android.Manifest
import android.app.Activity
import android.content.ContentUris
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.provider.Settings
import android.util.Size
import java.nio.ByteBuffer

/**
 * The phone's photos for Prism's import picker, called from Rust (`media_android.rs`) on any
 * thread: the read-photos permission, a MediaStore query of every image, thumbnails and file
 * descriptors for reading a photo by its content URI.
 */
object PrismMedia {
    @Volatile
    private var activity: Activity? = null

    /** Hands this class to the native side (it keeps the JavaVM and a reference to the class). */
    @JvmStatic
    private external fun nativeAttach()

    fun attach(a: Activity) {
        activity = a
        nativeAttach()
    }

    fun detach(a: Activity) {
        if (activity === a) activity = null
    }

    private fun permission(): String =
        if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_IMAGES
        else Manifest.permission.READ_EXTERNAL_STORAGE

    /** 1 when the photos may be read, else 0. */
    @JvmStatic
    fun access(): Int {
        val a = activity ?: return 0
        return if (a.checkSelfPermission(permission()) == PackageManager.PERMISSION_GRANTED) 1 else 0
    }

    /** Shows the system's permission dialog (nothing once the user refused for good). */
    @JvmStatic
    fun requestAccess() {
        val a = activity ?: return
        a.runOnUiThread { a.requestPermissions(arrayOf(permission()), REQUEST_CODE) }
    }

    /** Opens the app's page in the system settings. */
    @JvmStatic
    fun openAppSettings(): Boolean {
        val a = activity ?: return false
        return try {
            a.startActivity(
                Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", a.packageName, null))
            )
            true
        } catch (e: Exception) {
            false
        }
    }

    /**
     * Every image, newest first, as a flat array of [FIELDS] strings per image: content URI, file
     * name, album id, album name, MIME type, date (seconds since 1970).
     */
    @JvmStatic
    fun query(): Array<String> {
        val a = activity ?: return emptyArray()
        val collection = MediaStore.Images.Media.EXTERNAL_CONTENT_URI
        val projection = arrayOf(
            MediaStore.Images.Media._ID,
            MediaStore.Images.Media.DISPLAY_NAME,
            MediaStore.Images.Media.BUCKET_ID,
            MediaStore.Images.Media.BUCKET_DISPLAY_NAME,
            MediaStore.Images.Media.MIME_TYPE,
            MediaStore.Images.Media.DATE_TAKEN,
            MediaStore.Images.Media.DATE_MODIFIED,
        )
        val out = ArrayList<String>()
        a.contentResolver.query(
            collection, projection, null, null,
            "${MediaStore.Images.Media.DATE_MODIFIED} DESC",
        )?.use { c ->
            while (c.moveToNext()) {
                val id = c.getLong(0)
                // DATE_TAKEN is milliseconds and often missing; DATE_MODIFIED is seconds.
                val taken = if (c.isNull(5)) 0L else c.getLong(5) / 1000
                val date = if (taken > 0) taken else c.getLong(6)
                out.add(ContentUris.withAppendedId(collection, id).toString())
                out.add(c.getString(1) ?: "")
                out.add(c.getString(2) ?: "")
                out.add(c.getString(3) ?: "")
                out.add(c.getString(4) ?: "")
                out.add(date.toString())
            }
        }
        return out.toTypedArray()
    }

    /**
     * A thumbnail of [uri] about [size] pixels on its long edge: 8 bytes of width and height
     * (big-endian ints) followed by RGBA pixels, or null when there is none.
     */
    @JvmStatic
    fun thumbnail(uri: String, size: Int): ByteArray? {
        val a = activity ?: return null
        return try {
            val u = Uri.parse(uri)
            val bmp: Bitmap? = if (Build.VERSION.SDK_INT >= 29) {
                a.contentResolver.loadThumbnail(u, Size(size, size), null)
            } else {
                @Suppress("DEPRECATION")
                MediaStore.Images.Thumbnails.getThumbnail(
                    a.contentResolver, ContentUris.parseId(u),
                    MediaStore.Images.Thumbnails.MINI_KIND, BitmapFactory.Options(),
                )
            }
            bmp?.let { rgba(it) }
        } catch (e: Exception) {
            null
        }
    }

    private fun rgba(src: Bitmap): ByteArray {
        val bmp = if (src.config == Bitmap.Config.ARGB_8888) src else src.copy(Bitmap.Config.ARGB_8888, false)
        val buf = ByteBuffer.allocate(8 + bmp.width * bmp.height * 4)
        buf.putInt(bmp.width)
        buf.putInt(bmp.height)
        bmp.copyPixelsToBuffer(buf)
        return buf.array()
    }

    /** A file descriptor for reading [uri] (the caller owns and closes it), or -1. */
    @JvmStatic
    fun openFd(uri: String): Int {
        val a = activity ?: return -1
        return try {
            a.contentResolver.openFileDescriptor(Uri.parse(uri), "r")?.detachFd() ?: -1
        } catch (e: Exception) {
            -1
        }
    }

    private const val REQUEST_CODE = 0x5052
}
