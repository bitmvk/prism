package app.prism.editor

import android.Manifest
import android.app.Activity
import android.content.ContentUris
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.net.Uri
import android.os.Build
import android.provider.MediaStore
import android.provider.Settings
import android.util.Size

/**
 * The phone's photos for Prism's photo library, called from Rust (`media_android.rs`) on any
 * thread: the app's files folder, the read-photos permission, a MediaStore query of every
 * image, which images still exist, thumbnails, and file descriptors for reading a photo by its
 * content URI.
 */
object PrismMedia {
    @Volatile
    private var activity: Activity? = null

    /** Hands this class to the native side (it keeps the JavaVM and a reference to the class). */
    @JvmStatic
    private external fun nativeAttach()

    /** Tells the native side the app came back to the foreground. */
    @JvmStatic
    private external fun nativeResumed()

    fun attach(a: Activity) {
        activity = a
        nativeAttach()
    }

    fun resumed() {
        nativeResumed()
    }

    fun detach(a: Activity) {
        if (activity === a) activity = null
    }

    /** The app's private files folder (`Context.getFilesDir()`), or null. */
    @JvmStatic
    fun filesDir(): String? = try {
        activity?.filesDir?.absolutePath
    } catch (e: Exception) {
        null
    }

    private fun granted(a: Activity, p: String) =
        a.checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    /** 2 when every photo may be read, 1 for only the photos the user selected, else 0. */
    @JvmStatic
    fun access(): Int {
        val a = activity ?: return 0
        return when {
            Build.VERSION.SDK_INT >= 33 && granted(a, Manifest.permission.READ_MEDIA_IMAGES) -> 2
            Build.VERSION.SDK_INT >= 34 &&
                granted(a, Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED) -> 1
            Build.VERSION.SDK_INT < 33 && granted(a, Manifest.permission.READ_EXTERNAL_STORAGE) -> 2
            else -> 0
        }
    }

    /**
     * Shows the system's permission dialog (nothing once the user refused for good). On
     * Android 14+ it offers "Select photos" too, and asking again picks more.
     */
    @JvmStatic
    fun requestAccess() {
        val a = activity ?: return
        val wanted = when {
            Build.VERSION.SDK_INT >= 34 -> arrayOf(
                Manifest.permission.READ_MEDIA_IMAGES,
                Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED,
            )
            Build.VERSION.SDK_INT >= 33 -> arrayOf(Manifest.permission.READ_MEDIA_IMAGES)
            else -> arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE)
        }
        a.runOnUiThread { a.requestPermissions(wanted, REQUEST_CODE) }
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

    /** Separates the fields of one image in [query]'s answer. */
    private const val FIELD = '\u001f'
    /** Ends each image in [query]'s answer. */
    private const val RECORD = '\u001e'

    private fun clean(s: String?): String =
        (s ?: "").replace(FIELD, ' ').replace(RECORD, ' ')

    /**
     * Every image the app may read, as UTF-8 text: per image, the fields content URI, file
     * name, album id, album name, MIME type and date (seconds since 1970: when it was taken,
     * else when it was last modified), each ended by [FIELD], then [RECORD]. Null when the
     * query fails. Rust sorts them.
     */
    @JvmStatic
    fun query(): ByteArray? {
        val a = activity ?: return null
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
        return try {
            val out = StringBuilder()
            a.contentResolver.query(collection, projection, null, null, null)?.use { c ->
                while (c.moveToNext()) {
                    val id = c.getLong(0)
                    // DATE_TAKEN is milliseconds and often missing; DATE_MODIFIED is seconds.
                    val taken = if (c.isNull(5)) 0L else c.getLong(5) / 1000
                    val date = if (taken > 0) taken else c.getLong(6)
                    out.append(ContentUris.withAppendedId(collection, id).toString()).append(FIELD)
                    out.append(clean(c.getString(1))).append(FIELD)
                    out.append(clean(c.getString(2))).append(FIELD)
                    out.append(clean(c.getString(3))).append(FIELD)
                    out.append(clean(c.getString(4))).append(FIELD)
                    out.append(date).append(FIELD)
                    out.append(RECORD)
                }
            } ?: return null
            out.toString().toByteArray(Charsets.UTF_8)
        } catch (e: Exception) {
            null
        }
    }

    /** The `_ID` of every image in MediaStore, or null when they can't be listed. */
    @JvmStatic
    fun existingIds(): LongArray? {
        val a = activity ?: return null
        return try {
            val ids = ArrayList<Long>()
            a.contentResolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                arrayOf(MediaStore.Images.Media._ID), null, null, null,
            )?.use { c ->
                while (c.moveToNext()) ids.add(c.getLong(0))
            } ?: return null
            ids.toLongArray()
        } catch (e: Exception) {
            null
        }
    }

    /**
     * The system's thumbnail of [uri], about [size] pixels on its long edge: 8 bytes of width
     * and height (big-endian ints) followed by straight (not premultiplied) RGBA pixels, or null
     * when there is none.
     */
    @JvmStatic
    fun thumbnail(uri: String, size: Int): ByteArray? {
        val a = activity ?: return null
        return try {
            val u = Uri.parse(uri)
            val bmp: Bitmap? = if (Build.VERSION.SDK_INT >= 29) {
                // Upright already.
                a.contentResolver.loadThumbnail(u, Size(size, size), null)
            } else {
                @Suppress("DEPRECATION")
                val mini = MediaStore.Images.Thumbnails.getThumbnail(
                    a.contentResolver, ContentUris.parseId(u),
                    MediaStore.Images.Thumbnails.MINI_KIND, BitmapFactory.Options(),
                )
                // MINI_KIND thumbnails are stored unturned: turn them by the photo's
                // orientation, as the newer API does.
                mini?.let { upright(it, orientation(u)) }
            }
            bmp?.let {
                try {
                    rgba(it)
                } finally {
                    it.recycle()
                }
            }
        } catch (e: Exception) {
            null
        }
    }

    /** MediaStore's clockwise rotation of image `u`, in degrees (0 when unknown). */
    private fun orientation(u: Uri): Int {
        val a = activity ?: return 0
        @Suppress("DEPRECATION")
        val col = MediaStore.Images.ImageColumns.ORIENTATION
        return try {
            a.contentResolver.query(u, arrayOf(col), null, null, null)?.use { c ->
                if (c.moveToFirst() && !c.isNull(0)) c.getInt(0) else 0
            } ?: 0
        } catch (e: Exception) {
            0
        }
    }

    /** `bmp` turned clockwise by `degrees` (the same bitmap when 0; the old one is recycled). */
    private fun upright(bmp: Bitmap, degrees: Int): Bitmap {
        if (degrees % 360 == 0) return bmp
        val m = Matrix().apply { postRotate(degrees.toFloat()) }
        val turned = Bitmap.createBitmap(bmp, 0, 0, bmp.width, bmp.height, m, true)
        if (turned !== bmp) bmp.recycle()
        return turned
    }

    /** `getPixels` gives unpremultiplied 0xAARRGGBB for any bitmap config, without row padding. */
    private fun rgba(bmp: Bitmap): ByteArray {
        val w = bmp.width
        val h = bmp.height
        val px = IntArray(w * h)
        bmp.getPixels(px, 0, w, 0, 0, w, h)
        val out = ByteArray(8 + px.size * 4)
        for (i in 0 until 4) {
            out[i] = (w ushr (24 - 8 * i)).toByte()
            out[4 + i] = (h ushr (24 - 8 * i)).toByte()
        }
        var o = 8
        for (c in px) {
            out[o] = (c ushr 16).toByte()
            out[o + 1] = (c ushr 8).toByte()
            out[o + 2] = c.toByte()
            out[o + 3] = (c ushr 24).toByte()
            o += 4
        }
        return out
    }

    /**
     * Image file [bytes] decoded by the platform, for formats Rust can't decode (HEIC/HEIF):
     * upright, scaled down to [size] pixels on its long edge (0: full size), laid out as
     * [thumbnail]'s; null when the platform can't decode it either.
     */
    @JvmStatic
    fun decodeImage(bytes: ByteArray, size: Int): ByteArray? = try {
        val bmp = if (Build.VERSION.SDK_INT >= 28) decodeNew(bytes, size) else decodeOld(bytes, size)
        bmp?.let {
            try {
                rgba(it)
            } finally {
                it.recycle()
            }
        }
    } catch (e: Exception) {
        null
    } catch (e: OutOfMemoryError) {
        null
    }

    /** [decodeImage] on API 28+: ImageDecoder scales while decoding and turns by the EXIF orientation. */
    @android.annotation.TargetApi(28)
    private fun decodeNew(bytes: ByteArray, size: Int): Bitmap {
        val src = android.graphics.ImageDecoder.createSource(java.nio.ByteBuffer.wrap(bytes))
        return android.graphics.ImageDecoder.decodeBitmap(src) { d, info, _ ->
            d.allocator = android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
            val w = info.size.width
            val h = info.size.height
            val long = maxOf(w, h)
            if (size in 1 until long) {
                val k = size.toDouble() / long
                d.setTargetSize(maxOf(1, Math.round(w * k).toInt()), maxOf(1, Math.round(h * k).toInt()))
            }
        }
    }

    /** [decodeImage] before API 28: BitmapFactory subsampled by powers of two, then scaled and turned by EXIF. */
    private fun decodeOld(bytes: ByteArray, size: Int): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val long = maxOf(bounds.outWidth, bounds.outHeight)
        if (long <= 0) return null
        var sample = 1
        while (size > 0 && long / (sample * 2) >= size) sample *= 2
        val opts = BitmapFactory.Options().apply { inSampleSize = sample }
        var bmp = BitmapFactory.decodeByteArray(bytes, 0, bytes.size, opts) ?: return null
        val got = maxOf(bmp.width, bmp.height)
        if (size in 1 until got) {
            val k = size.toDouble() / got
            val w = maxOf(1, Math.round(bmp.width * k).toInt())
            val h = maxOf(1, Math.round(bmp.height * k).toInt())
            val scaled = Bitmap.createScaledBitmap(bmp, w, h, true)
            if (scaled !== bmp) bmp.recycle()
            bmp = scaled
        }
        val exif = android.media.ExifInterface(java.io.ByteArrayInputStream(bytes))
        val degrees = when (exif.getAttributeInt(android.media.ExifInterface.TAG_ORIENTATION, 1)) {
            android.media.ExifInterface.ORIENTATION_ROTATE_90 -> 90
            android.media.ExifInterface.ORIENTATION_ROTATE_180 -> 180
            android.media.ExifInterface.ORIENTATION_ROTATE_270 -> 270
            else -> 0
        }
        return upright(bmp, degrees)
    }

    /**
     * A file descriptor for reading [uri] (the caller owns and closes it); -1 when the photo is
     * gone, -2 for any other failure (no permission, I/O).
     */
    @JvmStatic
    fun openFd(uri: String): Int {
        val a = activity ?: return -2
        return try {
            a.contentResolver.openFileDescriptor(Uri.parse(uri), "r")?.detachFd() ?: -2
        } catch (e: java.io.FileNotFoundException) {
            -1
        } catch (e: Exception) {
            -2
        }
    }

    private const val REQUEST_CODE = 0x5052
}
