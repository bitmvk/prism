package app.prism.editor

import android.Manifest
import android.app.Activity
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaMuxer
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Size
import java.io.File
import java.nio.ByteBuffer

/**
 * The phone's photos for Prism's photo library, called from Rust (`media_android.rs`) on any
 * thread: the app's files folder, the read-photos permission, a MediaStore query of every
 * image, which images still exist, thumbnails, and file descriptors for reading a photo by its
 * content URI. Also exports: the export location (the "Prism" album, or a folder the user
 * picked), writing files there, and the HEIC encoder.
 */
object PrismMedia {
    @Volatile
    private var activity: Activity? = null

    /**
     * The application context, kept past the activity: exports (a Library batch) go on while
     * the activity is recreated.
     */
    @Volatile
    private var app: Context? = null

    /** Hands this class to the native side (it keeps the JavaVM and a reference to the class). */
    @JvmStatic
    private external fun nativeAttach()

    /** Tells the native side the app came back to the foreground. */
    @JvmStatic
    private external fun nativeResumed()

    fun attach(a: Activity) {
        activity = a
        app = a.applicationContext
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
            // Before Android 10 the Prism album is a public folder: writing it needs this too.
            Build.VERSION.SDK_INT < 29 -> arrayOf(
                Manifest.permission.READ_EXTERNAL_STORAGE,
                Manifest.permission.WRITE_EXTERNAL_STORAGE,
            )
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
     * Image file [bytes] (a direct buffer over Rust's memory, read only during the call)
     * decoded by the platform, for what Rust can't decode itself (HEIC/HEIF; a raw it can't
     * read): upright, sRGB, scaled down to [size] pixels on its long edge (0: full size). Laid
     * out in a direct buffer (native memory, as the bitmap's pixels are: a large photo never
     * sits on the Java heap) as width, height and row bytes (big-endian 32-bit) then the rows
     * of premultiplied RGBA. Null when the platform can't decode it, or when it is larger than
     * [maxPixels] (checked from its header, before its pixels are decoded).
     */
    @JvmStatic
    fun decodeImage(bytes: ByteBuffer, size: Int, maxPixels: Long): ByteBuffer? = try {
        val bmp = if (Build.VERSION.SDK_INT >= 28) {
            decodeNew(bytes, size, maxPixels)
        } else {
            val copy = ByteArray(bytes.remaining())
            bytes.duplicate().get(copy)
            decodeOld(copy, size, maxPixels)
        }
        bmp?.let {
            try {
                pixelBuffer(it)
            } finally {
                it.recycle()
            }
        }
    } catch (e: Exception) {
        null
    } catch (e: OutOfMemoryError) {
        null
    }

    /** Refuses a decode larger than allowed ([decodeImage]'s `maxPixels`). */
    private class TooLarge : Exception()

    /** [decodeImage] on API 28+: ImageDecoder scales while decoding and turns by the EXIF orientation. */
    @android.annotation.TargetApi(28)
    private fun decodeNew(bytes: ByteBuffer, size: Int, maxPixels: Long): Bitmap {
        val src = android.graphics.ImageDecoder.createSource(bytes)
        return android.graphics.ImageDecoder.decodeBitmap(src) { d, info, _ ->
            d.allocator = android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
            d.setTargetColorSpace(android.graphics.ColorSpace.get(android.graphics.ColorSpace.Named.SRGB))
            val w = info.size.width
            val h = info.size.height
            val long = maxOf(w, h)
            if (size in 1 until long) {
                val k = size.toDouble() / long
                d.setTargetSize(maxOf(1, Math.round(w * k).toInt()), maxOf(1, Math.round(h * k).toInt()))
            } else if (w.toLong() * h > maxPixels) {
                throw TooLarge()
            }
        }
    }

    /**
     * [decodeImage] before API 28 (anything BitmapFactory reads: not HEIF, which needs API 28):
     * BitmapFactory subsampled by powers of two, then scaled and turned by EXIF.
     */
    private fun decodeOld(bytes: ByteArray, size: Int, maxPixels: Long): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        val long = maxOf(bounds.outWidth, bounds.outHeight)
        if (long <= 0) return null
        var sample = 1
        while (size > 0 && long / (sample * 2) >= size) sample *= 2
        if (bounds.outWidth.toLong() * bounds.outHeight / (sample.toLong() * sample) > maxPixels) return null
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

    /** [bmp]'s pixels as [decodeImage] lays them out; null when they don't fit one buffer. */
    private fun pixelBuffer(bmp: Bitmap): ByteBuffer? {
        var b = bmp
        if (b.config != Bitmap.Config.ARGB_8888) {
            b = bmp.copy(Bitmap.Config.ARGB_8888, false) ?: return null
        }
        try {
            val bytes = b.rowBytes.toLong() * b.height
            if (bytes + 12 > Int.MAX_VALUE) return null
            val out = ByteBuffer.allocateDirect(12 + bytes.toInt())
            out.putInt(b.width).putInt(b.height).putInt(b.rowBytes)
            b.copyPixelsToBuffer(out)
            out.rewind()
            return out
        } finally {
            if (b !== bmp) b.recycle()
        }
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


    // ---- Exports ----

    /** The Prism album's folder under Pictures. */
    private const val ALBUM = "Prism"

    /** The Prism album before Android 10: a public folder. */
    @Suppress("DEPRECATION")
    private fun legacyAlbum(): File =
        File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_PICTURES), ALBUM)

    private fun treeParent(tree: Uri): Uri =
        DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))

    /**
     * The names of the files in the export location: the folder [treeUri], or the Prism album
     * when null. Null when they can't be listed.
     */
    @JvmStatic
    fun exportNames(treeUri: String?): Array<String>? {
        val a = app ?: return null
        return try {
            val names = ArrayList<String>()
            if (treeUri != null) {
                val tree = Uri.parse(treeUri)
                val children = DocumentsContract.buildChildDocumentsUriUsingTree(
                    tree, DocumentsContract.getTreeDocumentId(tree),
                )
                a.contentResolver.query(
                    children, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null,
                )?.use { c -> while (c.moveToNext()) c.getString(0)?.let { names.add(it) } } ?: return null
            } else if (Build.VERSION.SDK_INT >= 29) {
                a.contentResolver.query(
                    MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                    arrayOf(MediaStore.MediaColumns.DISPLAY_NAME),
                    "${MediaStore.MediaColumns.RELATIVE_PATH} = ?",
                    arrayOf("${Environment.DIRECTORY_PICTURES}/$ALBUM/"),
                    null,
                )?.use { c -> while (c.moveToNext()) c.getString(0)?.let { names.add(it) } } ?: return null
            } else {
                legacyAlbum().list()?.let { names.addAll(it) }
            }
            names.toTypedArray()
        } catch (e: Exception) {
            null
        }
    }

    /**
     * Creates the export file [name] ([mime]) in the folder [treeUri], or in the Prism album
     * when null, and returns its URI (a `file://` one in the pre-Android 10 album). An error
     * comes back as "!" and a message.
     */
    @JvmStatic
    fun createExport(treeUri: String?, name: String, mime: String): String {
        val a = app ?: return "!the app isn't ready"
        return try {
            if (treeUri != null) {
                DocumentsContract.createDocument(
                    a.contentResolver, treeParent(Uri.parse(treeUri)), mime, name,
                )?.toString() ?: "!the folder refused the file"
            } else if (Build.VERSION.SDK_INT >= 29) {
                val values = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, name)
                    put(MediaStore.MediaColumns.MIME_TYPE, mime)
                    put(MediaStore.MediaColumns.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/$ALBUM")
                    put(MediaStore.MediaColumns.IS_PENDING, 1)
                }
                a.contentResolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values)
                    ?.toString() ?: "!the Prism album refused the file"
            } else {
                if (a.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
                    PackageManager.PERMISSION_GRANTED
                ) {
                    requestAccess()
                    return "!Prism needs permission to save photos: allow it and export again"
                }
                val dir = legacyAlbum()
                if (!dir.isDirectory && !dir.mkdirs()) return "!can't create Pictures/$ALBUM"
                val f = File(dir, name)
                if (!f.createNewFile()) return "!${f.name} already exists"
                Uri.fromFile(f).toString()
            }
        } catch (e: Exception) {
            "!" + (e.message ?: e.toString())
        }
    }

    /** A file descriptor for writing the export [uri] (the caller owns and closes it), or -1. */
    @JvmStatic
    fun openExportFd(uri: String): Int {
        val a = app ?: return -1
        return try {
            val u = Uri.parse(uri)
            val pfd = if (u.scheme == "file") {
                ParcelFileDescriptor.open(
                    File(u.path!!),
                    ParcelFileDescriptor.MODE_WRITE_ONLY or ParcelFileDescriptor.MODE_TRUNCATE,
                )
            } else {
                a.contentResolver.openFileDescriptor(u, "w")
            }
            pfd?.detachFd() ?: -1
        } catch (e: Exception) {
            -1
        }
    }

    /**
     * Ends an export: when [ok], publishes it (MediaStore's pending flag cleared, or the
     * media scanner told) and returns its file name, or "!" and why it couldn't be published;
     * else deletes it and returns null.
     */
    @JvmStatic
    fun finishExport(uri: String, mime: String, ok: Boolean): String? {
        val a = app ?: return if (ok) "!the app isn't ready" else null
        val u = Uri.parse(uri)
        return try {
            if (u.scheme == "file") {
                val f = File(u.path!!)
                if (!ok) {
                    f.delete()
                    return null
                }
                MediaScannerConnection.scanFile(a, arrayOf(f.path), arrayOf(mime), null)
                return f.name
            }
            if (!ok) {
                if (u.authority == MediaStore.AUTHORITY) a.contentResolver.delete(u, null, null)
                else DocumentsContract.deleteDocument(a.contentResolver, u)
                return null
            }
            if (u.authority == MediaStore.AUTHORITY && Build.VERSION.SDK_INT >= 29) {
                val values = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
                // A row left pending stays hidden and is deleted after a week: an error.
                if (a.contentResolver.update(u, values, null, null) != 1) {
                    return "!the Prism album didn't publish the file"
                }
            }
            // The name the storage gave it; the caller keeps its own when this can't be read.
            try {
                a.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                    ?.use { c -> if (c.moveToFirst()) c.getString(0) else null } ?: ""
            } catch (e: Exception) {
                ""
            }
        } catch (e: Exception) {
            if (ok) "!" + (e.message ?: e.toString()) else null
        }
    }

    private const val REQUEST_FOLDER = 0x5053

    /** The folder picker's answer for [takePickedFolder]. */
    @Volatile
    private var pickedFolder: String? = null

    /** Opens the system folder picker (its answer arrives in [onActivityResult]). */
    @JvmStatic
    fun pickExportFolder(): Boolean {
        val a = activity ?: return false
        pickedFolder = null
        a.runOnUiThread {
            try {
                val i = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).addFlags(
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or
                        Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                        Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION,
                )
                a.startActivityForResult(i, REQUEST_FOLDER)
            } catch (e: Exception) {
                pickedFolder = ""
            }
        }
        return true
    }

    /**
     * The activity's result: a picked folder keeps its permission across restarts. False when
     * it was not the folder picker's.
     */
    fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?): Boolean {
        if (requestCode != REQUEST_FOLDER) return false
        val a = activity
        val tree = data?.data
        pickedFolder = if (a == null || resultCode != Activity.RESULT_OK || tree == null) {
            ""
        } else {
            try {
                a.contentResolver.takePersistableUriPermission(
                    tree,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
                val name = a.contentResolver.query(
                    treeParent(tree), arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME),
                    null, null, null,
                )?.use { c -> if (c.moveToFirst()) c.getString(0) else null }
                tree.toString() + FIELD + clean(name ?: tree.lastPathSegment)
            } catch (e: Exception) {
                ""
            }
        }
        return true
    }

    /** Gives up the kept permission on the folder [treeUri] (no longer the export location). */
    @JvmStatic
    fun releaseExportFolder(treeUri: String) {
        val a = app ?: return
        try {
            a.contentResolver.releasePersistableUriPermission(
                Uri.parse(treeUri),
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        } catch (e: Exception) {
            // Not held (already released, or revoked by the user): nothing to give up.
        }
    }

    /**
     * The folder picker's answer, once: the tree URI and its name separated by [FIELD], "" when
     * cancelled, null while there is none.
     */
    @JvmStatic
    fun takePickedFolder(): String? {
        val p = pickedFolder
        pickedFolder = null
        return p
    }

    // ---- HEIC ----

    /**
     * MediaCodec's hidden BUFFER_FLAG_MUXER_DATA: a sample the muxer stores as metadata (the
     * value androidx's HeifWriter passes too).
     */
    private const val MUXER_DATA_FLAG = 16

    /** HEIC grid tiles (as androidx's HeifWriter). */
    private const val TILE = 512

    /** An HEVC encoder that takes [TILE]-sized frames, or null. */
    private fun hevcEncoder(): MediaCodecInfo? = try {
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.firstOrNull { info ->
            info.isEncoder &&
                info.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true) } &&
                info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_HEVC)
                    .videoCapabilities.isSizeSupported(TILE, TILE)
        }
    } catch (e: Exception) {
        null
    }

    /**
     * HEIC can be written: Android 9+ (MediaMuxer's HEIF output) with an HEVC encoder. It walks
     * the codec list; the native side asks once per process.
     */
    @JvmStatic
    fun heicSupported(): Boolean = Build.VERSION.SDK_INT >= 28 && hevcEncoder() != null

    /**
     * Encodes a HEIC file at [outPath] from [yuv]: 8-bit full-range BT.709-matrix I420 (Y,
     * then U, then V, each row-major) of an even [width] × [height] sRGB image, at [quality]
     * 0–100, with [exif] (a TIFF block) when given. An image larger than a [TILE] on either side
     * is encoded as a grid of [TILE] tiles (the grid's size crops the edge tiles); a smaller one
     * as one frame of exactly its size, as androidx's HeifWriter does, so no padding reaches
     * the file. Returns null, or what went wrong.
     */
    @JvmStatic
    fun encodeHeic(yuv: ByteArray, width: Int, height: Int, quality: Int, exif: ByteArray?, outPath: String): String? {
        if (Build.VERSION.SDK_INT < 28) return "HEIC needs Android 9 or later"
        val info = hevcEncoder() ?: return "this phone has no HEVC encoder"
        val mime = MediaFormat.MIMETYPE_VIDEO_HEVC
        val caps = info.getCapabilitiesForType(mime)
        val grid = width > TILE || height > TILE
        val tw = if (grid) TILE else width
        val th = if (grid) TILE else height
        val cols = (width + tw - 1) / tw
        val rows = (height + th - 1) / th
        val tiles = cols * rows
        val fmt = MediaFormat.createVideoFormat(mime, tw, th)
        if (grid) {
            fmt.setInteger(MediaFormat.KEY_TILE_WIDTH, tw)
            fmt.setInteger(MediaFormat.KEY_TILE_HEIGHT, th)
            fmt.setInteger(MediaFormat.KEY_GRID_COLUMNS, cols)
            fmt.setInteger(MediaFormat.KEY_GRID_ROWS, rows)
        }
        fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 0)
        fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
        // The pixels are sRGB, so BT.709 primaries and (in `i420`) BT.709 matrix coefficients,
        // full range. MediaFormat has no sRGB transfer: SDR_VIDEO (BT.709's curve) is the
        // closest it offers, and what the muxer's nclx box will say.
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_FULL)
        fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, tiles)
        fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, if (tiles > 1) 120 else 30)
        val enc = caps.encoderCapabilities
        if (enc.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CQ)) {
            val r = enc.qualityRange
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CQ)
            fmt.setInteger(MediaFormat.KEY_QUALITY, (r.lower + (r.upper - r.lower) * quality / 100.0).toInt())
        } else {
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR)
            // Bits for one image (the frame rate is the tile count), as HeifWriter sizes them.
            val bits = (width.toLong() * height * 1.5 * 8 * 0.25 * quality / 100.0).toLong()
            fmt.setInteger(MediaFormat.KEY_BIT_RATE, caps.videoCapabilities.bitrateRange.clamp(bits.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()))
        }

        var codec: MediaCodec? = null
        var muxer: MediaMuxer? = null
        return try {
            codec = MediaCodec.createByCodecName(info.name)
            codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            codec.start()
            muxer = MediaMuxer(outPath, MediaMuxer.OutputFormat.MUXER_OUTPUT_HEIF)
            val out = MediaCodec.BufferInfo()
            var track = -1
            var queued = 0
            var written = 0
            var inputDone = false
            val deadline = System.nanoTime() + 300_000_000_000L
            while (written < tiles) {
                if (System.nanoTime() > deadline) return "the HEVC encoder timed out"
                if (!inputDone) {
                    val i = codec.dequeueInputBuffer(10_000)
                    if (i >= 0) {
                        if (queued < tiles) {
                            val image = codec.getInputImage(i) ?: return "the HEVC encoder gave no input image"
                            copyTile(yuv, width, height, image, (queued % cols) * tw, (queued / cols) * th, tw, th)
                            // One frame's I420 size: fetching the input buffer again would
                            // invalidate the image just filled.
                            codec.queueInputBuffer(i, 0, tw * th * 3 / 2, queued * 1_000_000L / tiles, 0)
                            queued++
                        } else {
                            codec.queueInputBuffer(i, 0, 0, 1_000_000L, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                            inputDone = true
                        }
                    }
                }
                val o = codec.dequeueOutputBuffer(out, 10_000)
                if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    val f = codec.outputFormat
                    f.setString(MediaFormat.KEY_MIME, MediaFormat.MIMETYPE_IMAGE_ANDROID_HEIC)
                    f.setInteger(MediaFormat.KEY_WIDTH, width)
                    f.setInteger(MediaFormat.KEY_HEIGHT, height)
                    if (grid) {
                        f.setInteger(MediaFormat.KEY_TILE_WIDTH, tw)
                        f.setInteger(MediaFormat.KEY_TILE_HEIGHT, th)
                        f.setInteger(MediaFormat.KEY_GRID_ROWS, rows)
                        f.setInteger(MediaFormat.KEY_GRID_COLUMNS, cols)
                    }
                    track = muxer.addTrack(f)
                    muxer.start()
                    if (exif != null) {
                        // MediaMuxer makes a sample starting "Exif\0\0" the image's Exif item.
                        val header = byteArrayOf(0x45, 0x78, 0x69, 0x66, 0, 0)
                        val b = ByteBuffer.allocateDirect(header.size + exif.size)
                        b.put(header).put(exif).flip()
                        val bi = MediaCodec.BufferInfo()
                        bi.set(0, b.remaining(), 0, MUXER_DATA_FLAG)
                        muxer.writeSampleData(track, b, bi)
                    }
                } else if (o >= 0) {
                    val config = out.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                    if (!config && out.size > 0) {
                        if (track < 0) return "the HEVC encoder sent data before its format"
                        val b = codec.getOutputBuffer(o) ?: return "the HEVC encoder lost a buffer"
                        b.position(out.offset)
                        b.limit(out.offset + out.size)
                        val bi = MediaCodec.BufferInfo()
                        bi.set(b.position(), b.remaining(), out.presentationTimeUs, 0)
                        muxer.writeSampleData(track, b, bi)
                        written++
                    }
                    val eos = out.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
                    codec.releaseOutputBuffer(o, false)
                    if (eos && written < tiles) return "the HEVC encoder stopped early"
                }
            }
            muxer.stop()
            null
        } catch (e: Exception) {
            e.message ?: e.toString()
        } finally {
            try { codec?.stop() } catch (e: Exception) {}
            codec?.release()
            try { muxer?.release() } catch (e: Exception) {}
        }
    }

    /** Copies the tile at ([left], [top]) of the I420 [src] into the encoder's [dst] image. */
    private fun copyTile(src: ByteArray, w: Int, h: Int, dst: Image, left: Int, top: Int, tw: Int, th: Int) {
        val planes = dst.planes
        for (n in 0 until 3) {
            val div = if (n == 0) 1 else 2
            val pw = w / div
            val base = when (n) {
                0 -> 0
                1 -> w * h
                else -> w * h + pw * (h / div)
            }
            val buf = planes[n].buffer
            val rowStride = planes[n].rowStride
            val pixelStride = planes[n].pixelStride
            val cw = minOf(tw, w - left) / div
            val ch = minOf(th, h - top) / div
            for (y in 0 until ch) {
                val s = base + (top / div + y) * pw + left / div
                val d = y * rowStride
                if (pixelStride == 1) {
                    buf.position(d)
                    buf.put(src, s, cw)
                } else {
                    for (x in 0 until cw) buf.put(d + x * pixelStride, src[s + x])
                }
            }
        }
    }

    private const val REQUEST_CODE = 0x5052
}
