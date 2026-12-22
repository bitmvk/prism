package app.prism.editor

import android.Manifest
import android.app.Activity
import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.ContentUris
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.database.ContentObserver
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
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Size
import java.io.File
import java.io.FileOutputStream
import java.io.PrintWriter
import java.io.StringWriter
import java.nio.ByteBuffer

object PrismMedia {
    @Volatile
    private var activity: Activity? = null

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var crashHandlerInstalled = false

    private const val DIAG_FILE = "diag.log"

    @JvmStatic
    private external fun nativeAttach()

    @JvmStatic
    private external fun nativeResumed()

    @JvmStatic
    private external fun nativeMemoryRanLow()

    @JvmStatic
    private external fun nativeImagesChanged()

    private var imagesObserver: ContentObserver? = null

    private fun appendDiag(line: String) {
        try {
            val dir = appContext?.filesDir ?: activity?.filesDir ?: return
            FileOutputStream(File(dir, DIAG_FILE), true).use {
                it.write((line + "\n").toByteArray(Charsets.UTF_8))
            }
        } catch (_: Exception) {
        }
    }

    fun attach(a: Activity) {
        activity = a
        appContext = a.applicationContext
        installCrashHandler()
        nativeAttach()
    }

    fun watchImages(context: Context) {
        if (imagesObserver != null) return
        val observer = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) {
                nativeImagesChanged()
            }
        }
        try {
            context.contentResolver.registerContentObserver(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, observer,
            )
            imagesObserver = observer
        } catch (e: RuntimeException) {
            appendDiag("[android] can't watch the photos for changes: $e")
        }
    }

    private fun installCrashHandler() {
        if (crashHandlerInstalled) return
        crashHandlerInstalled = true
        val prev = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { t, e ->
            val sw = StringWriter()
            e.printStackTrace(PrintWriter(sw))
            appendDiag("[android] uncaught exception on ${t.name}:\n${sw}")
            prev?.uncaughtException(t, e)
        }
    }

    fun resumed() {
        nativeResumed()
    }

    fun memoryRanLow() {
        nativeMemoryRanLow()
    }

    fun recordTrimMemory(level: Int) {
        appendDiag("[android] onTrimMemory level=$level")
    }

    @JvmStatic
    fun diagnostics(): String {
        return try {
            val ctx = appContext ?: activity
            val sb = StringBuilder()
            sb.append("device=${Build.MANUFACTURER} ${Build.MODEL} hardware=${Build.HARDWARE} board=${Build.BOARD}")
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                sb.append(" soc=${Build.SOC_MODEL}")
            }
            sb.append("\nandroid=${Build.VERSION.RELEASE} sdk=${Build.VERSION.SDK_INT} java_max_heap_mb=${Runtime.getRuntime().maxMemory() / (1024L * 1024L)}\n")
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && ctx != null) {
                val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager
                val infos = am?.getHistoricalProcessExitReasons(ctx.packageName, 0, 5)
                infos?.forEach { info ->
                    sb.append("exit: reason=${exitReasonName(info.reason)}(${info.reason}) status=${info.status} importance=${info.importance} pss=${info.pss / 1024}MB rss=${info.rss / 1024}MB ts=${info.timestamp} desc=${info.description ?: ""}\n")
                    info.traceInputStream?.use { stream ->
                        if (info.reason == ApplicationExitInfo.REASON_CRASH_NATIVE) {
                            val raw = readUpTo(stream, 2 * 1024 * 1024)
                            sb.append(decodeTombstoneProto(raw))
                        } else {
                            val raw = readUpTo(stream, 4096)
                            val trace = String(raw, Charsets.UTF_8).replace("\u0000", "")
                            sb.append("trace:\n$trace\n")
                        }
                    }
                }
            }
            sb.toString()
        } catch (e: Exception) {
            ""
        }
    }

    private fun readUpTo(stream: java.io.InputStream, maxBytes: Int): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val chunk = ByteArray(8192)
        var total = 0
        while (total < maxBytes) {
            val r = stream.read(chunk, 0, minOf(chunk.size, maxBytes - total))
            if (r < 0) break
            out.write(chunk, 0, r)
            total += r
        }
        return out.toByteArray()
    }

    private class ProtoReader(private val data: ByteArray, private val end: Int = data.size) {
        var pos = 0
        fun hasMore() = pos < end
        fun readVarint(): Long {
            var shift = 0
            var result = 0L
            while (pos < end && shift < 64) {
                val b = data[pos++].toInt() and 0xFF
                result = result or ((b and 0x7F).toLong() shl shift)
                if ((b and 0x80) == 0) break
                shift += 7
            }
            return result
        }
        fun readBytes(): ByteArray {
            val len = readVarint().toInt().coerceAtLeast(0).coerceAtMost(end - pos)
            val slice = data.copyOfRange(pos, pos + len)
            pos += len
            return slice
        }
        fun readString(): String = String(readBytes(), Charsets.UTF_8).replace("\u0000", "")
        fun skip(wireType: Int) {
            when (wireType) {
                0 -> readVarint()
                1 -> pos = minOf(end, pos + 8)
                2 -> {
                    val len = readVarint().toInt().coerceAtLeast(0)
                    pos = minOf(end, pos + len)
                }
                5 -> pos = minOf(end, pos + 4)
                else -> pos = end
            }
        }
    }

    private fun decodeTombstoneProto(raw: ByteArray): String {
        val sb = StringBuilder()
        var crashTid = 0L
        var sigName = ""
        var sigCode = ""
        var faultAddr = 0L
        var abortMsg = ""
        var cause = ""
        val threads = LinkedHashMap<Long, ByteArray>()
        val r = ProtoReader(raw)
        while (r.hasMore()) {
            val tag = r.readVarint()
            val field = (tag ushr 3).toInt()
            val wire = (tag and 7L).toInt()
            when {
                field == 6 && wire == 0 -> crashTid = r.readVarint()
                field == 10 && wire == 2 -> {
                    val sr = ProtoReader(r.readBytes())
                    while (sr.hasMore()) {
                        val st = sr.readVarint()
                        val sf = (st ushr 3).toInt()
                        val sw = (st and 7L).toInt()
                        when {
                            sf == 2 && sw == 2 -> sigName = sr.readString()
                            sf == 4 && sw == 2 -> sigCode = sr.readString()
                            sf == 6 && sw == 0 -> faultAddr = sr.readVarint()
                            else -> sr.skip(sw)
                        }
                    }
                }
                field == 14 && wire == 2 -> abortMsg = r.readString()
                field == 15 && wire == 2 -> {
                    val cr = ProtoReader(r.readBytes())
                    while (cr.hasMore()) {
                        val ct = cr.readVarint()
                        val cf = (ct ushr 3).toInt()
                        val cw = (ct and 7L).toInt()
                        if (cf == 1 && cw == 2 && cause.isEmpty()) cause = cr.readString() else cr.skip(cw)
                    }
                }
                field == 16 && wire == 2 -> {
                    val mr = ProtoReader(r.readBytes())
                    var key = 0L
                    var value: ByteArray? = null
                    while (mr.hasMore()) {
                        val mt = mr.readVarint()
                        val mf = (mt ushr 3).toInt()
                        val mw = (mt and 7L).toInt()
                        when {
                            mf == 1 && mw == 0 -> key = mr.readVarint()
                            mf == 2 && mw == 2 -> value = mr.readBytes()
                            else -> mr.skip(mw)
                        }
                    }
                    if (value != null && (key == crashTid || threads.isEmpty())) {
                        threads[key] = value
                    }
                }
                else -> r.skip(wire)
            }
        }
        sb.append("tombstone: tid=$crashTid sig=$sigName code=$sigCode addr=0x${java.lang.Long.toHexString(faultAddr)}")
        if (cause.isNotEmpty()) sb.append(" cause=$cause")
        if (abortMsg.isNotEmpty()) sb.append(" abort=$abortMsg")
        sb.append("\n")
        val target = threads[crashTid] ?: threads.values.firstOrNull()
        if (target != null) {
            val tr = ProtoReader(target)
            var tName = ""
            val frames = ArrayList<String>()
            while (tr.hasMore()) {
                val tt = tr.readVarint()
                val tf = (tt ushr 3).toInt()
                val tw = (tt and 7L).toInt()
                when {
                    tf == 2 && tw == 2 -> tName = tr.readString()
                    tf == 4 && tw == 2 -> {
                        val fr = ProtoReader(tr.readBytes())
                        var relPc = 0L
                        var fnName = ""
                        var fnOff = 0L
                        var fileName = ""
                        while (fr.hasMore()) {
                            val ft = fr.readVarint()
                            val ff = (ft ushr 3).toInt()
                            val fw = (ft and 7L).toInt()
                            when {
                                ff == 1 && fw == 0 -> relPc = fr.readVarint()
                                ff == 4 && fw == 2 -> fnName = fr.readString()
                                ff == 5 && fw == 0 -> fnOff = fr.readVarint()
                                ff == 6 && fw == 2 -> fileName = fr.readString()
                                else -> fr.skip(fw)
                            }
                        }
                        val idx = frames.size.toString().padStart(2, '0')
                        val sym = if (fnName.isNotEmpty()) " ($fnName+0x${java.lang.Long.toHexString(fnOff)})" else ""
                        frames.add("  #$idx pc 0x${java.lang.Long.toHexString(relPc)} $fileName$sym")
                    }
                    else -> tr.skip(tw)
                }
            }
            sb.append("crashing_thread=$tName frames=${frames.size}\n")
            for (f in frames.take(24)) sb.append(f).append("\n")
        }
        return sb.toString()
    }

    private fun exitReasonName(reason: Int): String = when (reason) {
        ApplicationExitInfo.REASON_LOW_MEMORY -> "LOW_MEMORY"
        ApplicationExitInfo.REASON_CRASH_NATIVE -> "CRASH_NATIVE"
        ApplicationExitInfo.REASON_CRASH -> "CRASH"
        ApplicationExitInfo.REASON_ANR -> "ANR"
        ApplicationExitInfo.REASON_SIGNALED -> "SIGNALED"
        ApplicationExitInfo.REASON_EXIT_SELF -> "EXIT_SELF"
        ApplicationExitInfo.REASON_USER_REQUESTED -> "USER_REQUESTED"
        ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE -> "EXCESSIVE_RESOURCE_USAGE"
        ApplicationExitInfo.REASON_INITIALIZATION_FAILURE -> "INITIALIZATION_FAILURE"
        ApplicationExitInfo.REASON_PERMISSION_CHANGE -> "PERMISSION_CHANGE"
        ApplicationExitInfo.REASON_OTHER -> "OTHER"
        else -> "UNKNOWN"
    }

    @JvmStatic
    fun shareText(title: String, body: String): Boolean {
        val a = activity ?: return false
        a.runOnUiThread {
            try {
                val send = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_SUBJECT, title)
                    putExtra(Intent.EXTRA_TEXT, body)
                }
                a.startActivity(Intent.createChooser(send, title))
            } catch (_: Exception) {
            }
        }
        return true
    }

    fun detach(a: Activity) {
        if (activity === a) activity = null
    }

    @JvmStatic
    fun filesDir(): String? = try {
        activity?.filesDir?.absolutePath
    } catch (e: Exception) {
        null
    }

    private const val ACCESS_NONE = 0
    private const val ACCESS_SELECTED_PHOTOS = 1
    private const val ACCESS_FULL = 2

    private const val FD_PHOTO_GONE = -1
    private const val FD_FAILED = -2

    private const val ERROR_PREFIX = "!"

    private const val MILLIS_PER_SECOND = 1000L

    private const val SIZE_HEADER_BYTES = 8
    private const val SIZE_AND_ROW_BYTES_HEADER_BYTES = 12

    private fun granted(a: Activity, p: String) =
        a.checkSelfPermission(p) == PackageManager.PERMISSION_GRANTED

    @JvmStatic
    fun access(): Int {
        val a = activity ?: return ACCESS_NONE
        return when {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && granted(a, Manifest.permission.READ_MEDIA_IMAGES) -> ACCESS_FULL
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE &&
                granted(a, Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED) -> ACCESS_SELECTED_PHOTOS
            Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU && granted(a, Manifest.permission.READ_EXTERNAL_STORAGE) -> ACCESS_FULL
            else -> ACCESS_NONE
        }
    }

    @JvmStatic
    fun requestAccess() {
        val a = activity ?: return
        val wanted = when {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE -> arrayOf(
                Manifest.permission.READ_MEDIA_IMAGES,
                Manifest.permission.READ_MEDIA_VISUAL_USER_SELECTED,
            )
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU -> arrayOf(Manifest.permission.READ_MEDIA_IMAGES)
            Build.VERSION.SDK_INT < Build.VERSION_CODES.Q -> arrayOf(
                Manifest.permission.READ_EXTERNAL_STORAGE,
                Manifest.permission.WRITE_EXTERNAL_STORAGE,
            )
            else -> arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE)
        }
        a.runOnUiThread { a.requestPermissions(wanted, REQUEST_PERMISSIONS) }
    }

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

    private const val FIELD_END = '\u001f'
    private const val RECORD_END = '\u001e'

    private fun clean(s: String?): String =
        (s ?: "").replace(FIELD_END, ' ').replace(RECORD_END, ' ')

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
                    val takenSeconds = if (c.isNull(5)) 0L else c.getLong(5) / MILLIS_PER_SECOND
                    val modifiedSeconds = c.getLong(6)
                    val date = if (takenSeconds > 0) takenSeconds else modifiedSeconds
                    out.append(ContentUris.withAppendedId(collection, id).toString()).append(FIELD_END)
                    out.append(clean(c.getString(1))).append(FIELD_END)
                    out.append(clean(c.getString(2))).append(FIELD_END)
                    out.append(clean(c.getString(3))).append(FIELD_END)
                    out.append(clean(c.getString(4))).append(FIELD_END)
                    out.append(date).append(FIELD_END)
                    out.append(modifiedSeconds).append(FIELD_END)
                    out.append(RECORD_END)
                }
            } ?: return null
            out.toString().toByteArray(Charsets.UTF_8)
        } catch (e: Exception) {
            null
        }
    }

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

    @JvmStatic
    fun thumbnail(uri: String, size: Int): ByteBuffer? {
        val a = activity ?: return null
        return try {
            val u = Uri.parse(uri)
            val bmp: Bitmap? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                a.contentResolver.loadThumbnail(u, Size(size, size), null)?.let {
                    uprightIfUnrotated(a, u, it)
                }
            } else {
                uprightMiniThumbnail(a, u)
            }
            bmp?.let {
                try {
                    straightRgbaAfterSize(it)
                } finally {
                    it.recycle()
                }
            }
        } catch (e: Exception) {
            null
        } catch (e: OutOfMemoryError) {
            null
        }
    }

    private fun uprightIfUnrotated(a: Activity, u: Uri, bmp: Bitmap): Bitmap {
        if (bmp.width == bmp.height) return bmp
        val cols = arrayOf(
            MediaStore.Images.ImageColumns.ORIENTATION,
            MediaStore.Images.ImageColumns.WIDTH,
            MediaStore.Images.ImageColumns.HEIGHT,
        )
        val meta = try {
            a.contentResolver.query(u, cols, null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    Triple(
                        if (c.isNull(0)) 0 else c.getInt(0),
                        if (c.isNull(1)) 0 else c.getInt(1),
                        if (c.isNull(2)) 0 else c.getInt(2),
                    )
                } else {
                    null
                }
            }
        } catch (e: Exception) {
            null
        } ?: return bmp
        val degrees = ((meta.first % 360) + 360) % 360
        if (degrees != 90 && degrees != 270) return bmp
        val w = meta.second
        val h = meta.third
        val unrotated = if (w > 0 && h > 0 && w != h) {
            (bmp.width > bmp.height) == (w > h)
        } else {
            bmp.width > bmp.height
        }
        return if (unrotated) upright(bmp, degrees) else bmp
    }

    private fun uprightMiniThumbnail(a: Activity, u: Uri): Bitmap? {
        @Suppress("DEPRECATION")
        val unturned = MediaStore.Images.Thumbnails.getThumbnail(
            a.contentResolver, ContentUris.parseId(u),
            MediaStore.Images.Thumbnails.MINI_KIND, BitmapFactory.Options(),
        )
        return unturned?.let { upright(it, orientation(u)) }
    }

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

    private fun upright(bmp: Bitmap, degrees: Int): Bitmap {
        if (degrees % 360 == 0) return bmp
        val m = Matrix().apply { postRotate(degrees.toFloat()) }
        val turned = Bitmap.createBitmap(bmp, 0, 0, bmp.width, bmp.height, m, true)
        if (turned !== bmp) bmp.recycle()
        return turned
    }

    private fun straightRgbaAfterSize(bmp: Bitmap): ByteBuffer? {
        val w = bmp.width
        val h = bmp.height
        val pixels = w.toLong() * h
        val bytes = SIZE_HEADER_BYTES.toLong() + pixels * 4
        if (bytes > Int.MAX_VALUE) return null
        val px = IntArray(pixels.toInt())
        bmp.getPixels(px, 0, w, 0, 0, w, h)
        val out = ByteBuffer.allocateDirect(bytes.toInt())
        out.putInt(w).putInt(h)
        for (i in px.indices) px[i] = Integer.rotateLeft(px[i], 8)
        out.asIntBuffer().put(px)
        out.rewind()
        return out
    }

    @JvmStatic
    fun decodeImage(bytes: ByteBuffer, size: Int, maxPixels: Long): ByteBuffer? = try {
        val bmp = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            decodeNew(bytes, size, maxPixels)
        } else {
            val copy = ByteArray(bytes.remaining())
            bytes.duplicate().get(copy)
            decodeOld(copy, size, maxPixels)
        }
        bmp?.let {
            try {
                premultipliedRowsAfterHeader(it)
            } finally {
                it.recycle()
            }
        }
    } catch (e: Exception) {
        null
    } catch (e: OutOfMemoryError) {
        null
    }

    private class TooLarge : Exception()

    @android.annotation.TargetApi(Build.VERSION_CODES.P)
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

    private fun premultipliedRowsAfterHeader(bmp: Bitmap): ByteBuffer? {
        var b = bmp
        if (b.config != Bitmap.Config.ARGB_8888) {
            b = bmp.copy(Bitmap.Config.ARGB_8888, false) ?: return null
        }
        try {
            val bytes = b.rowBytes.toLong() * b.height
            if (bytes + SIZE_AND_ROW_BYTES_HEADER_BYTES > Int.MAX_VALUE) return null
            val out = ByteBuffer.allocateDirect(SIZE_AND_ROW_BYTES_HEADER_BYTES + bytes.toInt())
            out.putInt(b.width).putInt(b.height).putInt(b.rowBytes)
            b.copyPixelsToBuffer(out)
            out.rewind()
            return out
        } finally {
            if (b !== bmp) b.recycle()
        }
    }

    @JvmStatic
    fun openFd(uri: String): Int {
        val a = activity ?: return FD_FAILED
        return try {
            a.contentResolver.openFileDescriptor(Uri.parse(uri), "r")?.detachFd() ?: FD_FAILED
        } catch (e: java.io.FileNotFoundException) {
            FD_PHOTO_GONE
        } catch (e: Exception) {
            FD_FAILED
        }
    }

    private const val ALBUM_FOLDER = "Prism"

    @Suppress("DEPRECATION")
    private fun publicPicturesAlbum(): File =
        File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_PICTURES), ALBUM_FOLDER)

    private fun treeParent(tree: Uri): Uri =
        DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree))

    @JvmStatic
    fun exportNames(treeUri: String?): Array<String>? {
        val a = appContext ?: return null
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
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                a.contentResolver.query(
                    MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                    arrayOf(MediaStore.MediaColumns.DISPLAY_NAME),
                    "${MediaStore.MediaColumns.RELATIVE_PATH} = ?",
                    arrayOf("${Environment.DIRECTORY_PICTURES}/$ALBUM_FOLDER/"),
                    null,
                )?.use { c -> while (c.moveToNext()) c.getString(0)?.let { names.add(it) } } ?: return null
            } else {
                publicPicturesAlbum().list()?.let { names.addAll(it) }
            }
            names.toTypedArray()
        } catch (e: Exception) {
            null
        }
    }

    @JvmStatic
    fun createExport(treeUri: String?, name: String, mime: String): String {
        val a = appContext ?: return ERROR_PREFIX + "the app isn't ready"
        return try {
            if (treeUri != null) {
                DocumentsContract.createDocument(
                    a.contentResolver, treeParent(Uri.parse(treeUri)), mime, name,
                )?.toString() ?: ERROR_PREFIX + "the folder refused the file"
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val values = ContentValues().apply {
                    put(MediaStore.MediaColumns.DISPLAY_NAME, name)
                    put(MediaStore.MediaColumns.MIME_TYPE, mime)
                    put(MediaStore.MediaColumns.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/$ALBUM_FOLDER")
                    put(MediaStore.MediaColumns.IS_PENDING, 1)
                }
                a.contentResolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values)
                    ?.toString() ?: ERROR_PREFIX + "the Prism album refused the file"
            } else {
                if (a.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
                    PackageManager.PERMISSION_GRANTED
                ) {
                    requestAccess()
                    return ERROR_PREFIX + "Prism needs permission to save photos: allow it and export again"
                }
                val dir = publicPicturesAlbum()
                if (!dir.isDirectory && !dir.mkdirs()) return ERROR_PREFIX + "can't create Pictures/$ALBUM_FOLDER"
                val f = File(dir, name)
                if (!f.createNewFile()) return ERROR_PREFIX + "${f.name} already exists"
                Uri.fromFile(f).toString()
            }
        } catch (e: Exception) {
            ERROR_PREFIX + (e.message ?: e.toString())
        }
    }

    @JvmStatic
    fun openExportFd(uri: String): Int {
        val a = appContext ?: return FD_FAILED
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
            pfd?.detachFd() ?: FD_FAILED
        } catch (e: Exception) {
            FD_FAILED
        }
    }

    @JvmStatic
    fun finishExport(uri: String, mime: String, ok: Boolean): String? {
        val a = appContext ?: return if (ok) ERROR_PREFIX + "the app isn't ready" else null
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
            if (u.authority == MediaStore.AUTHORITY && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val values = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
                if (a.contentResolver.update(u, values, null, null) != 1) {
                    return ERROR_PREFIX + "the Prism album didn't publish the file"
                }
            }
            try {
                a.contentResolver.query(u, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)
                    ?.use { c -> if (c.moveToFirst()) c.getString(0) else null } ?: ""
            } catch (e: Exception) {
                ""
            }
        } catch (e: Exception) {
            if (ok) ERROR_PREFIX + (e.message ?: e.toString()) else null
        }
    }

    private const val REQUEST_FOLDER = 0x5053

    @Volatile
    private var pickedFolder: String? = null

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
                tree.toString() + FIELD_END + clean(name ?: tree.lastPathSegment)
            } catch (e: Exception) {
                ""
            }
        }
        return true
    }

    @JvmStatic
    fun releaseExportFolder(treeUri: String) {
        val a = appContext ?: return
        try {
            a.contentResolver.releasePersistableUriPermission(
                Uri.parse(treeUri),
                Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
            )
        } catch (notHeld: Exception) {
        }
    }

    @JvmStatic
    fun takePickedFolder(): String? {
        val p = pickedFolder
        pickedFolder = null
        return p
    }

    private const val BUFFER_FLAG_MUXER_DATA = 16

    private const val GRID_TILE_PX = 512

    private fun hevcEncoder(): MediaCodecInfo? = try {
        MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.firstOrNull { info ->
            info.isEncoder &&
                info.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_VIDEO_HEVC, ignoreCase = true) } &&
                info.getCapabilitiesForType(MediaFormat.MIMETYPE_VIDEO_HEVC)
                    .videoCapabilities.isSizeSupported(GRID_TILE_PX, GRID_TILE_PX)
        }
    } catch (e: Exception) {
        null
    }

    @JvmStatic
    fun heicSupported(): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && hevcEncoder() != null

    @JvmStatic
    fun encodeHeic(yuv: ByteBuffer, width: Int, height: Int, quality: Int, exif: ByteArray?, outPath: String): String? {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.P) return "HEIC needs Android 9 or later"
        val info = hevcEncoder() ?: return "this phone has no HEVC encoder"
        val mime = MediaFormat.MIMETYPE_VIDEO_HEVC
        val caps = info.getCapabilitiesForType(mime)
        val grid = width > GRID_TILE_PX || height > GRID_TILE_PX
        val tw = if (grid) GRID_TILE_PX else width
        val th = if (grid) GRID_TILE_PX else height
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
        setFullRangeBt709ColorAspects(fmt)
        fmt.setInteger(MediaFormat.KEY_FRAME_RATE, tiles)
        fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, if (tiles > 1) 120 else 30)
        val enc = caps.encoderCapabilities
        if (enc.isBitrateModeSupported(MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CQ)) {
            val r = enc.qualityRange
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CQ)
            fmt.setInteger(MediaFormat.KEY_QUALITY, (r.lower + (r.upper - r.lower) * quality / 100.0).toInt())
        } else {
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR)
            val bits = heifWriterImageBits(width, height, quality)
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
            val deadline = System.nanoTime() + ENCODE_TIMEOUT_NS
            while (written < tiles) {
                if (System.nanoTime() > deadline) return "the HEVC encoder timed out"
                if (!inputDone) {
                    val i = codec.dequeueInputBuffer(DEQUEUE_TIMEOUT_US)
                    if (i >= 0) {
                        if (queued < tiles) {
                            val image = codec.getInputImage(i) ?: return "the HEVC encoder gave no input image"
                            copyTile(yuv, width, height, image, (queued % cols) * tw, (queued / cols) * th, tw, th)
                            codec.queueInputBuffer(i, 0, i420FrameBytes(tw, th), queued * MICROS_PER_SECOND / tiles, 0)
                            queued++
                        } else {
                            codec.queueInputBuffer(i, 0, 0, MICROS_PER_SECOND, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                            inputDone = true
                        }
                    }
                }
                val o = codec.dequeueOutputBuffer(out, DEQUEUE_TIMEOUT_US)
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
                        val b = ByteBuffer.allocateDirect(EXIF_ITEM_SAMPLE_PREFIX.size + exif.size)
                        b.put(EXIF_ITEM_SAMPLE_PREFIX).put(exif).flip()
                        val bi = MediaCodec.BufferInfo()
                        bi.set(0, b.remaining(), 0, BUFFER_FLAG_MUXER_DATA)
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
        } catch (e: OutOfMemoryError) {
            "out of memory"
        } finally {
            try { codec?.stop() } catch (e: Exception) {}
            codec?.release()
            try { muxer?.release() } catch (e: Exception) {}
        }
    }

    private const val ENCODE_TIMEOUT_NS = 300_000_000_000L
    private const val DEQUEUE_TIMEOUT_US = 10_000L
    private const val MICROS_PER_SECOND = 1_000_000L

    private val EXIF_ITEM_SAMPLE_PREFIX = "Exif\u0000\u0000".toByteArray(Charsets.US_ASCII)

    private fun i420FrameBytes(w: Int, h: Int): Int = w * h * 3 / 2

    private const val I420_BYTES_PER_PIXEL = 1.5
    private const val HEIF_WRITER_BITS_PER_I420_BIT = 0.25

    private fun heifWriterImageBits(width: Int, height: Int, quality: Int): Long =
        (width.toLong() * height * I420_BYTES_PER_PIXEL * 8 * HEIF_WRITER_BITS_PER_I420_BIT * quality / 100.0).toLong()

    private fun setFullRangeBt709ColorAspects(fmt: MediaFormat) {
        fmt.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
        fmt.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_FULL)
        fmt.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
    }

    private fun copyTile(src: ByteBuffer, w: Int, h: Int, dst: Image, left: Int, top: Int, tw: Int, th: Int) {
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
                    val srcSlice = src.duplicate()
                    srcSlice.position(s)
                    srcSlice.limit(s + cw)
                    buf.position(d)
                    buf.put(srcSlice)
                } else {
                    for (x in 0 until cw) buf.put(d + x * pixelStride, src.get(s + x))
                }
            }
        }
    }

    private const val REQUEST_PERMISSIONS = 0x5052
}
