// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.app.Activity
import androidx.appcompat.app.AppCompatActivity
import android.app.NotificationManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ResolveInfo
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.Settings
import android.graphics.pdf.PdfRenderer
import android.os.ParcelFileDescriptor
import android.media.MediaMetadataRetriever
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.util.Base64
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.activity.result.ActivityResult
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.Collections
import java.util.concurrent.Executors

@InvokeArg
class KeepaliveConfigArgs {
    var bgEnabled: Boolean = true
}

@InvokeArg
class StartArgs {
    lateinit var title: String
    lateinit var body: String
    var sharedDir: String = ""
    var httpPort: Int = 0
    var appRunning: Boolean = true
}

@InvokeArg
class ImageDataArgs {
    lateinit var path: String
    var maxPx: Int = 640
}

@InvokeArg
class OpenFileArgs {
    lateinit var path: String
    lateinit var mime: String
}

@InvokeArg
class SaveGalleryArgs {
    lateinit var path: String
    lateinit var name: String
    lateinit var mime: String
}

@InvokeArg
class PickSavePathArgs {
    var defaultName: String = ""
    var mime: String = ""
}

@InvokeArg
class VideoDataArgs {
    lateinit var path: String
    var thumbnail: Boolean = false
    var maxPx: Int = 360
}

@InvokeArg
class QueryOpenWithArgs {
    lateinit var path: String
    lateinit var mime: String
}

@InvokeArg
class OpenWithPackageArgs {
    lateinit var path: String
    lateinit var mime: String
    lateinit var packageName: String
}

@InvokeArg
class RevealPathArgs {
    lateinit var path: String
}

@InvokeArg
class ShareFileArgs {
    lateinit var path: String
    var mime: String = ""
}

@InvokeArg
class SaveUriArgs {
    lateinit var path: String
    lateinit var uri: String
}

@InvokeArg
class PdfPathArgs {
    lateinit var path: String
}

@InvokeArg
class PdfPageArgs {
    lateinit var path: String
    var index: Int = 0
    var maxWidth: Int = 1400
}

@InvokeArg
class PermissionArgs {
    lateinit var kind: String
}

@InvokeArg
class NotifyArgs {
    lateinit var title: String
    lateinit var body: String
    /** 点击通知体要打开的 deep-link（如 jc-shell://transfer?open=<sessionKey>），为空则打开主界面 */
    var deepLink: String = ""
}

@InvokeArg
class BadgeArgs {
    var count: Int = 0
}

@InvokeArg
class NotificationSettingsArgs {
    var dnd: Boolean = false
}

@InvokeArg
class PickImagesArgs {
    /** true = 同时放行图片与视频（发送图片按钮要能选相册里的视频） */
    var includeVideo: Boolean = false
}

@TauriPlugin(
    permissions = [
        Permission(alias = "gallery", strings = [android.Manifest.permission.READ_MEDIA_IMAGES]),
        Permission(alias = "galleryLegacy", strings = [android.Manifest.permission.READ_EXTERNAL_STORAGE]),
        Permission(alias = "storageWrite", strings = [android.Manifest.permission.WRITE_EXTERNAL_STORAGE]),
        Permission(alias = "camera", strings = [android.Manifest.permission.CAMERA]),
        Permission(alias = "notifications", strings = [android.Manifest.permission.POST_NOTIFICATIONS]),
    ]
)
class LanKeepalivePlugin(private val activity: Activity) : Plugin(activity) {
    /** 相册图片落盘是重 IO，放后台线程池；主线程只负责解析 Intent 和回调 JS */
    private val ioExecutor = Executors.newFixedThreadPool(4)

    companion object {
        private const val REQ_STORAGE = 0x4C42
        private val pendingDeepLinks = Collections.synchronizedList(mutableListOf<String>())
        private var coldStartCaptured = false

        fun captureColdStartDeepLink(intent: Intent?) {
            if (coldStartCaptured) return
            coldStartCaptured = true
            captureDeepLink(intent)
        }

        fun captureDeepLink(intent: Intent?) {
            val url = intent?.data?.toString().orEmpty()
            val uri = runCatching { Uri.parse(url) }.getOrNull() ?: return
            if (!uri.scheme.equals("jc-shell", ignoreCase = true) ||
                !uri.host.equals("transfer", ignoreCase = true)
            ) return
            enqueueDeepLink(url)
        }

        fun enqueueDeepLink(url: String) {
            if (pendingDeepLinks.contains(url)) return
            pendingDeepLinks.add(url)
        }
    }

    init {
        runCatching {
            val installationId = Settings.Secure.getString(activity.contentResolver, Settings.Secure.ANDROID_ID)
            if (!installationId.isNullOrBlank()) setRustInstallationId(installationId)
        }
        // 鸿蒙兼容层尽力识别：只影响心跳上报的平台名（对端头像），不影响设备 ID
        runCatching { setRustPlatform(LanPlatform.name) }
        captureColdStartDeepLink(activity.intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        captureDeepLink(intent)
    }

    @Command
    fun take_pending_deep_links(invoke: Invoke) {
        val urls = synchronized(pendingDeepLinks) {
            val snapshot = ArrayList<String>(pendingDeepLinks)
            pendingDeepLinks.clear()
            snapshot
        }
        val result = JSObject()
        val array = org.json.JSONArray()
        for (url in urls) array.put(url)
        result.put("urls", array)
        invoke.resolve(result)
    }

    @Volatile private var uiFg = false
    @Volatile private var startedCount = 0
    private var lifecycleCallbacksRegistered = false

    private val uiStateHandler = Handler(Looper.getMainLooper())
    private val uiStateTask = object : Runnable {
        override fun run() {
            if (!uiFg) return
            LanUiState.write(activity, true)
            uiStateHandler.postDelayed(this, 2000L)
        }
    }

    private fun applyUiForeground(fg: Boolean) {
        uiFg = fg
        LanNotifications.appForeground = fg
        LanUiState.write(activity, fg)
        uiStateHandler.removeCallbacks(uiStateTask)
        if (fg) uiStateHandler.postDelayed(uiStateTask, 2000L)
        try { setRustAppRunning(if (fg) 1 else 0) } catch (_: UnsatisfiedLinkError) { }
        try { setRustAppForeground(if (fg) 1 else 0) } catch (_: UnsatisfiedLinkError) { }
    }

    override fun load(webView: android.webkit.WebView) {
        super.load(webView)
        runCatching {
            if (!lifecycleCallbacksRegistered) {
                lifecycleCallbacksRegistered = true
                activity.application.registerActivityLifecycleCallbacks(object : android.app.Application.ActivityLifecycleCallbacks {
                    override fun onActivityStarted(a: Activity) {
                        startedCount++
                        if (startedCount > 0) applyUiForeground(true)
                    }
                    override fun onActivityStopped(a: Activity) {
                        startedCount = maxOf(0, startedCount - 1)
                        if (startedCount == 0) applyUiForeground(false)
                    }
                    override fun onActivityCreated(a: Activity, s: android.os.Bundle?) {}
                    override fun onActivityResumed(a: Activity) {}
                    override fun onActivityPaused(a: Activity) {}
                    override fun onActivitySaveInstanceState(a: Activity, outState: android.os.Bundle) {}
                    override fun onActivityDestroyed(a: Activity) {}
                })
            }
            // 插件晚于 Activity onResume 加载时会错过初始回调，直接从 Lifecycle 当前态补齐。
            val currentState = (activity as? androidx.lifecycle.LifecycleOwner)?.lifecycle?.currentState
            val fgNow = currentState?.isAtLeast(androidx.lifecycle.Lifecycle.State.STARTED) == true
            startedCount = if (fgNow) maxOf(1, startedCount) else 0
            applyUiForeground(fgNow)
        }
    }

    override fun onResume() {
        super.onResume()
        applyUiForeground(true)
    }

    override fun onPause() {
        applyUiForeground(false)
        super.onPause()
    }

    override fun onDestroy(activity: AppCompatActivity) {
        super.onDestroy(activity)
        uiFg = false
        startedCount = 0
        applyUiForeground(false)
        try { setRustAppRunning(0) } catch (_: UnsatisfiedLinkError) { }
    }

    private external fun setRustAppRunning(running: Int)
    private external fun setRustAppForeground(foreground: Int)
    private external fun setRustInstallationId(installationId: String)
    private external fun setRustPlatform(platform: String)

    /**
     * 解析打开文件所需的 MIME。
     * 后缀 apk 必须固定为安装包类型，否则 MimeTypeMap 识别不到会回退通配类型，
     * 系统安装器按安装包 MIME 过滤将匹配不到；其余未知类型再回退通配类型。
     */
    private fun resolveMime(file: File, raw: String): String {
        val ext = file.extension.lowercase()
        if (ext == "apk") return "application/vnd.android.package-archive"
        if (!raw.isBlank() && raw != "application/octet-stream") return raw
        return MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
    }

    private fun resolverFor(intent: Intent): ResolveInfo? {
        return try {
            activity.packageManager.resolveActivity(intent, PackageManager.MATCH_DEFAULT_ONLY)
        } catch (_: Exception) { null }
    }

    @Command
    fun start(invoke: Invoke) {
        val args = invoke.parseArgs(StartArgs::class.java)
        val title = if (args.title.isNotEmpty()) args.title else "本地互传运行中"
        val body = if (args.body.isNotEmpty()) args.body else "正在后台保持局域网连接，可传输文件"

        val intent = Intent(activity, LanKeepaliveService::class.java).apply {
            action = LanKeepaliveService.ACTION_START
            putExtra(LanKeepaliveService.EXTRA_TITLE, title)
            putExtra(LanKeepaliveService.EXTRA_BODY, body)
            putExtra(LanKeepaliveService.EXTRA_SHARED_DIR, args.sharedDir)
            putExtra(LanKeepaliveService.EXTRA_HTTP_PORT, args.httpPort)
            putExtra(LanKeepaliveService.EXTRA_APP_RUNNING, args.appRunning)
        }
        try {
            ContextCompat.startForegroundService(activity, intent)
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("启动前台服务失败: ${e.message}")
        }
    }

    @Command
    fun set_keepalive_config(invoke: Invoke) {
        val args = invoke.parseArgs(KeepaliveConfigArgs::class.java)
        activity.getSharedPreferences("jc_lan_keepalive", Context.MODE_PRIVATE)
            .edit().putBoolean("keepalive_bg_enabled", args.bgEnabled).apply()
        invoke.resolve()
    }

    @Command
    fun stop(invoke: Invoke) {
        val intent = Intent(activity, LanKeepaliveService::class.java).apply {
            action = LanKeepaliveService.ACTION_STOP
        }
        try {
            // 不能用 stopService：若 START 意图尚未被处理，服务会在 startForeground 之前
            // 被销毁，触发系统 5 秒契约超时杀掉整个应用。改为投递 STOP 意图，
            // 由服务先履行 startForeground 契约、再确认无活跃接收后自行停止。
            ContextCompat.startForegroundService(activity, intent)
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("停止前台服务失败: ${e.message}")
        }
    }

    @Command
    fun is_active(invoke: Invoke) {
        // 服务位于独立 :lankeepalive 进程，主进程静态布尔值 running 不可靠，按系统运行中服务查询。
        val result = JSObject()
        result.put("active", keepaliveServiceRunning())
        invoke.resolve(result)
    }

    private fun keepaliveServiceRunning(): Boolean = try {
        val am = activity.getSystemService(Context.ACTIVITY_SERVICE) as? android.app.ActivityManager
        am?.getRunningServices(100)?.any { it.service.className == LanKeepaliveService::class.java.name } == true
    } catch (_: Exception) { LanKeepaliveService.running }

    /** 「后台离线接收」菜单用：系统侧真实状态（通知授权 / 电池优化白名单 / 保活服务是否在跑） */
    @Command
    fun background_status(invoke: Invoke) {
        val result = JSObject()
        try {
            val pm = activity.getSystemService(Context.POWER_SERVICE) as? PowerManager
            result.put("notificationsGranted", backgroundNotificationsGranted())
            result.put("batteryOptimizationIgnored", pm?.isIgnoringBatteryOptimizations(activity.packageName) ?: true)
            result.put("serviceActive", keepaliveServiceRunning())
            invoke.resolve(result)
        } catch (e: Exception) {
            invoke.reject("查询后台状态失败: ${e.message}")
        }
    }

    /**
     * 申请电池优化白名单：优先弹系统「允许忽略电池优化」授权弹窗；
     * 弹窗不可用（部分 ROM 屏蔽）时依次回退到系统电池优化列表页 / 应用详情页，
     * 保证用户总能进入对应的系统设置页。已加入白名单时直接返回 shown=false。
     */
    @Command
    fun request_battery_exemption(invoke: Invoke) {
        val result = JSObject()
        try {
            val pm = activity.getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (pm?.isIgnoringBatteryOptimizations(activity.packageName) == true) {
                result.put("shown", false)
                result.put("batteryOptimizationIgnored", true)
                invoke.resolve(result)
                return
            }
            val candidates = mutableListOf<Intent>()
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                candidates += Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
                    .setData(Uri.parse("package:${activity.packageName}"))
                // MIUI 省电策略页（无标准弹窗时直达本应用的省电设置）
                if (Build.MANUFACTURER.equals("xiaomi", ignoreCase = true) ||
                    Build.BRAND.equals("redmi", ignoreCase = true)) {
                    val appLabel = try {
                        activity.applicationInfo.loadLabel(activity.packageManager).toString()
                    } catch (_: Exception) { "JC Shell" }
                    candidates += Intent().setClassName(
                        "com.miui.securitycenter",
                        "com.miui.powerkeeper.ui.HiddenAppsConfigActivity"
                    ).putExtra("package_name", activity.packageName)
                        .putExtra("package_label", appLabel)
                }
                candidates += Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
            }
            candidates += Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                .setData(Uri.parse("package:${activity.packageName}"))
            for (intent in candidates) {
                try {
                    intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                    activity.startActivity(intent)
                    result.put("shown", true)
                    result.put("batteryOptimizationIgnored", false)
                    invoke.resolve(result)
                    return
                } catch (_: Exception) { }
            }
            invoke.reject("无法打开电池优化白名单设置页")
        } catch (e: Exception) {
            invoke.reject("打开电池优化白名单设置失败: ${e.message}")
        }
    }

    /** 获取真实设备名：优先用户设置的蓝牙名，其次设备型号 */
    @Command
    fun device_name(invoke: Invoke) {
        val name = try {
            val bluetoothName = android.provider.Settings.Secure.getString(
                activity.contentResolver, "bluetooth_name"
            )
            if (!bluetoothName.isNullOrBlank()) bluetoothName
            else Build.MODEL
        } catch (e: Exception) {
            Build.MODEL
        }
        val result = JSObject()
        result.put("name", name ?: "Android Device")
        invoke.resolve(result)
    }

    /**
     * PDF 页数与本页尺寸（单位 pt）。
     * WebView 里 pdfjs 的 module worker 在 asset:// 下加载不稳定，移动端改用系统 PdfRenderer
     * 直接渲染成图片，既能保证可打开，也不用把整份 PDF 读成 base64 塞进 JS。
     */
    @Command
    fun pdf_info(invoke: Invoke) {
        var pfd: ParcelFileDescriptor? = null
        var renderer: PdfRenderer? = null
        try {
            val args = invoke.parseArgs(PdfPathArgs::class.java)
            val src = File(args.path)
            if (!src.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
            pfd = ParcelFileDescriptor.open(src, ParcelFileDescriptor.MODE_READ_ONLY)
            renderer = PdfRenderer(pfd)
            // 必须显式组装 JSONArray：直接把 List<Map> 塞进 JSObject 会退化成
            // Java Map.toString() 的字符串，Rust 侧报 expected a sequence。
            val pages = org.json.JSONArray()
            for (i in 0 until renderer.pageCount) {
                val page = renderer.openPage(i)
                try {
                    val item = JSObject()
                    item.put("width", page.width)
                    item.put("height", page.height)
                    pages.put(item)
                } finally {
                    page.close()
                }
            }
            val out = JSObject()
            out.put("pages", pages)
            invoke.resolve(out)
        } catch (e: Exception) {
            invoke.reject("解析 PDF 失败: ${e.message}")
        } finally {
            try { renderer?.close() } catch (_: Exception) {}
            try { pfd?.close() } catch (_: Exception) {}
        }
    }

    /** 渲染 PDF 指定页为 JPEG data URL（按 maxWidth 缩放，白底） */
    @Command
    fun pdf_page(invoke: Invoke) {
        var pfd: ParcelFileDescriptor? = null
        var renderer: PdfRenderer? = null
        try {
            val args = invoke.parseArgs(PdfPageArgs::class.java)
            val src = File(args.path)
            if (!src.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
            pfd = ParcelFileDescriptor.open(src, ParcelFileDescriptor.MODE_READ_ONLY)
            renderer = PdfRenderer(pfd)
            if (args.index < 0 || args.index >= renderer.pageCount) {
                throw IllegalArgumentException("页码超出范围: ${args.index}")
            }
            val page = renderer.openPage(args.index)
            val bitmap: Bitmap
            try {
                val targetW = args.maxWidth.coerceIn(320, 2400)
                val ratio = page.height.toFloat() / page.width.toFloat()
                val w = if (page.width > targetW) targetW else page.width
                val h = (w * ratio).toInt().coerceAtLeast(1)
                bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                bitmap.eraseColor(Color.WHITE)
                page.render(bitmap, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
            } finally {
                page.close()
            }
            val bos = ByteArrayOutputStream()
            try {
                bitmap.compress(Bitmap.CompressFormat.JPEG, 85, bos)
            } finally {
                bitmap.recycle()
            }
            val out = JSObject()
            out.put("data", "data:image/jpeg;base64," + Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP))
            invoke.resolve(out)
        } catch (e: Exception) {
            invoke.reject("渲染 PDF 页面失败: ${e.message}")
        } finally {
            try { renderer?.close() } catch (_: Exception) {}
            try { pfd?.close() } catch (_: Exception) {}
        }
    }

    /**
     * 生成本地图片预览 data URL。
     * Android WebView 对 asset:// 协议加载 app 私有目录文件不稳定，
     * 故由原生解码并按最大边长缩放后返回 base64，前端直接用作 img.src。
     */
    @Command
    fun image_data(invoke: Invoke) {
        val args = try {
            invoke.parseArgs(ImageDataArgs::class.java)
        } catch (e: Exception) {
            invoke.reject("生成图片预览失败: ${e.message}")
            return
        }
        // run_mobile_plugin 由 Tauri 投递到 Android 主线程执行：Bitmap 解码 + Base64
        // 是图片独有重活，留在主线程会卡住 WebView（用户感知为「发图片后 APP 卡住」）。
        // 主线程只解析参数，重活丢到 ioExecutor，完成后回主线程 resolve。
        ioExecutor.execute {
            try {
                val max = if (args.maxPx > 0) args.maxPx else 640
                val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
                BitmapFactory.decodeFile(args.path, bounds)
                var sample = 1
                while (maxOf(bounds.outWidth, bounds.outHeight) / sample > max * 2) sample *= 2
                val source = BitmapFactory.decodeFile(
                    args.path, BitmapFactory.Options().apply { inSampleSize = sample }
                ) ?: throw IllegalArgumentException("无法解码图片")
                val scaled = if (max > 0 && (source.width > max || source.height > max)) {
                    val ratio = max.toFloat() / maxOf(source.width, source.height)
                    Bitmap.createScaledBitmap(
                        source,
                        (source.width * ratio).toInt().coerceAtLeast(1),
                        (source.height * ratio).toInt().coerceAtLeast(1),
                        true
                    )
                } else source
                val bos = ByteArrayOutputStream()
                scaled.compress(Bitmap.CompressFormat.JPEG, 82, bos)
                val data = "data:image/jpeg;base64," + Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP)
                if (scaled !== source) scaled.recycle()
                source.recycle()
                val result = JSObject()
                result.put("data", data)
                Handler(Looper.getMainLooper()).post { invoke.resolve(result) }
            } catch (e: Exception) {
                Handler(Looper.getMainLooper()).post {
                    invoke.reject("生成图片预览失败: ${e.message}")
                }
            }
        }
    }

    /**
     * 用系统默认程序打开文件。
     * tauri-plugin-opener 在 Android 上把裸路径当 URI 传给 ACTION_VIEW 会失败；
     * 这里先复制到 cache 目录，再用 FileProvider 生成 content:// URI 并授权读取。
     */
    @Command
    fun open_file(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(OpenFileArgs::class.java)
            val src = File(args.path)
            if (!src.exists()) throw IllegalArgumentException("文件不存在: ${args.path}")
            val dir = File(activity.cacheDir, "lan-open").apply { mkdirs() }
            val safeName = src.name.replace(Regex("[^\\w.\\-]"), "_")
            val dst = File(dir, safeName)
            src.copyTo(dst, overwrite = true)
            val uri: Uri = FileProvider.getUriForFile(
                activity, "${activity.packageName}.fileprovider", dst
            )
            val mime = resolveMime(src, args.mime)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            val resolved = resolverFor(intent) ?: throw IllegalStateException(
                if (mime == "application/vnd.android.package-archive")
                    "未找到应用安装器，请在系统设置中允许安装未知来源应用"
                else "没有可打开此文件的应用"
            )
            resolved.activityInfo.packageName?.let {
                activity.grantUriPermission(it, uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            activity.startActivity(intent)
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("打开文件失败: ${e.message}")
        }
    }

    /** 采样亮度：近黑帧不适合做相册式封面。 */
    private fun isFrameTooDark(frame: Bitmap): Boolean {
        val sample = if (frame.width > 32 || frame.height > 32) {
            Bitmap.createScaledBitmap(frame, 32, 32, false)
        } else frame
        try {
            var bright = 0
            var total = 0
            for (y in 0 until sample.height) {
                for (x in 0 until sample.width) {
                    val color = sample.getPixel(x, y)
                    val r = (color shr 16) and 0xFF
                    val g = (color shr 8) and 0xFF
                    val b = color and 0xFF
                    if (0.299 * r + 0.587 * g + 0.114 * b > 24) bright += 1
                    total += 1
                }
            }
            return total == 0 || bright * 100 < total * 3
        } finally {
            if (sample !== frame) sample.recycle()
        }
    }

    /**
     * 视频预览：thumbnail=true 返回封面的 data URL；否则返回可供应用内 <video> 播放的
     * FileProvider content:// URI（已授权读取），避免 asset:// 在 Android WebView 下无法播放。
     *
     * 性能要点：插件命令由 Tauri 投递到 **Android 主线程**执行，而封面提取是
     * MediaMetadataRetriever.setDataSource + 最多 4 次 getFrameAtTime 解码 —— 一个几十 MB
     * 的视频就是主线程被占住数秒：整个 WebView 不绘制（用户看到黑屏）、触摸无响应（卡住）。
     * 因此主线程只解析参数，解码/落盘/Base64 全部丢到 ioExecutor，完成后回主线程 resolve。
     */
    @Command
    fun video_data(invoke: Invoke) {
        val args = try {
            invoke.parseArgs(VideoDataArgs::class.java)
        } catch (e: Exception) {
            invoke.reject("生成视频预览失败: ${e.message}")
            return
        }
        ioExecutor.execute {
            try {
                val src = File(args.path)
                if (!src.isFile) throw IllegalArgumentException("视频文件不存在: ${args.path}")
                val result = JSObject()
                if (args.thumbnail) {
                    val retriever = MediaMetadataRetriever()
                    try {
                        retriever.setDataSource(src.absolutePath)
                        val durationMs = retriever
                            .extractMetadata(MediaMetadataRetriever.METADATA_KEY_DURATION)
                            ?.toLongOrNull() ?: 0L
                        // 很多视频首帧是黑场，按「10% 时长 → 1 秒 → 50% → 0 秒」依次尝试，
                        // 取第一张非近黑画面，效果与系统相册封面一致。
                        val candidates = linkedSetOf(
                            (durationMs / 10).coerceAtLeast(1) * 1000L,
                            1_000_000L,
                            (durationMs / 2).coerceAtLeast(1) * 1000L,
                            0L,
                        )
                        var chosen: Bitmap? = null
                        for (timeUs in candidates) {
                            val candidate = try {
                                retriever.getFrameAtTime(timeUs, MediaMetadataRetriever.OPTION_CLOSEST_SYNC)
                            } catch (_: Exception) {
                                null
                            } ?: continue
                            if (!isFrameTooDark(candidate)) {
                                chosen?.recycle()
                                chosen = candidate
                                break
                            }
                            if (chosen == null) chosen = candidate else candidate.recycle()
                        }
                        val frame = chosen ?: throw IllegalArgumentException("无法提取视频封面")
                        val max = if (args.maxPx > 0) args.maxPx else 360
                        val ratio = max.toFloat() / maxOf(frame.width, frame.height)
                        val scaled = if (ratio < 1f) Bitmap.createScaledBitmap(
                            frame, (frame.width * ratio).toInt().coerceAtLeast(1),
                            (frame.height * ratio).toInt().coerceAtLeast(1), true
                        ) else frame
                        val bos = ByteArrayOutputStream()
                        scaled.compress(Bitmap.CompressFormat.JPEG, 78, bos)
                        result.put("data", "data:image/jpeg;base64," + Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP))
                        if (scaled !== frame) scaled.recycle()
                        frame.recycle()
                    } finally {
                        retriever.release()
                    }
                } else {
                    val dir = File(activity.cacheDir, "lan-video").apply { mkdirs() }
                    val dst = File(dir, src.name.replace(Regex("[^\\w.\\-]"), "_"))
                    if (!dst.exists() || dst.length() != src.length()) src.copyTo(dst, overwrite = true)
                    val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", dst)
                    // 给 WebView 授予读取权限，content:// 可直接作为 video.src
                    activity.grantUriPermission(activity.packageName, uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    result.put("uri", uri.toString())
                }
                Handler(Looper.getMainLooper()).post { invoke.resolve(result) }
            } catch (e: Exception) {
                Handler(Looper.getMainLooper()).post {
                    invoke.reject("生成视频预览失败: ${e.message}")
                }
            }
        }
    }

    /** 查询能打开该文件类型的已安装应用，按类型推荐优先排序。 */
    @Command
    fun query_open_with(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(QueryOpenWithArgs::class.java)
            val resolvedMime = resolveMime(File(args.path), args.mime)
            val viewIntent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(Uri.parse("content://jc-shell/preview"), resolvedMime)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            val pm = activity.packageManager
            val resolved: List<ResolveInfo> = pm.queryIntentActivities(viewIntent, PackageManager.MATCH_DEFAULT_ONLY)
            val ext = File(args.path).extension.lowercase()
            fun score(pkg: String): Int {
                val p = pkg.lowercase()
                val keyword = when (ext) {
                    "doc", "docx" -> listOf("wps", "office", "word")
                    "xls", "xlsx", "csv" -> listOf("wps", "office", "excel")
                    "ppt", "pptx" -> listOf("wps", "office", "slide")
                    "pdf" -> listOf("pdf", "wps", "office", "reader")
                    "zip", "rar", "7z", "tar", "gz" -> listOf("zip", "rar", "7z", "unarchiver", "compress")
                    "mp4", "mov", "mkv", "avi", "webm" -> listOf("video", "player", "mx", "gallery")
                    else -> emptyList()
                }
                var s = 0
                for ((i, k) in keyword.withIndex()) if (p.contains(k)) s += 100 - i * 10
                if (p.contains("jc-shell")) s -= 50
                return s
            }
            val apps = resolved.mapNotNull { info ->
                val pkg = info.activityInfo.packageName
                val label = try { info.loadLabel(pm).toString() } catch (_: Exception) { pkg }
                val icon = try {
                    appIconDataUrl(info.loadIcon(pm))
                } catch (_: Exception) { "" }
                Triple(pkg, label, icon) to score(pkg)
            }.sortedByDescending { it.second }
            // 必须显式组装 JSONArray：List<Map> 直接放进 JSObject 会被转成
            // Java Map.toString() 字符串，Rust 侧报 expected a sequence。
            val array = org.json.JSONArray()
            for ((info, _) in apps) {
                val item = JSObject()
                item.put("packageName", info.first)
                item.put("label", info.second)
                item.put("icon", info.third)
                array.put(item)
            }
            val out = JSObject()
            out.put("apps", array)
            invoke.resolve(out)
        } catch (e: Exception) {
            invoke.reject(e.message ?: "查询应用列表失败")
        }
    }

    /** 把任意 Drawable（含 AdaptiveIconDrawable）画成 96px PNG data URL，
     *  避免大图标拖慢「使用其他软件打开」列表的传输与渲染。 */
    private fun appIconDataUrl(drawable: Drawable?): String {
        if (drawable == null) return ""
        val size = 96
        val bmp = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888)
        try {
            val canvas = Canvas(bmp)
            drawable.setBounds(0, 0, size, size)
            drawable.draw(canvas)
            val bos = ByteArrayOutputStream()
            bmp.compress(Bitmap.CompressFormat.PNG, 80, bos)
            return "data:image/png;base64," + Base64.encodeToString(bos.toByteArray(), Base64.NO_WRAP)
        } finally {
            bmp.recycle()
        }
    }

    /** 用用户选择的应用打开文件 */
    @Command
    fun open_with_package(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(OpenWithPackageArgs::class.java)
            val src = File(args.path)
            if (!src.isFile) throw IllegalArgumentException("文件不存在")
            val dir = File(activity.cacheDir, "lan-open").apply { mkdirs() }
            val dst = File(dir, src.name.replace(Regex("[^\\w.\\-]"), "_"))
            src.copyTo(dst, overwrite = true)
            val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", dst)
            val mime = resolveMime(src, args.mime)
            val intent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(uri, mime)
                setPackage(args.packageName)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            activity.grantUriPermission(args.packageName, uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
            activity.startActivity(intent)
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("使用其他应用打开失败: ${e.message}")
        }
    }

    /** 在系统文件管理器中打开文件所在目录；私有目录先对齐到公共下载目录，再多级兜底。 */
    @Command
    fun reveal_path(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(RevealPathArgs::class.java)
            val file = File(args.path)
            val privateDir = if (file.isDirectory) file else file.parentFile
                ?: throw IllegalArgumentException("无法定位文件所在目录")
            // 接收的文件默认在 App 私有目录，系统文件管理器根本看不到；
            // 这里先把目录对齐到公共 Download/JC Shell（已有副本直接复用，没有则复制一份），
            // 「打开所在目录」打开的才是用户真正能翻到文件的位置。
            val dir = publicRevealDir(file) ?: privateDir
            if (openDirectory(dir)) {
                invoke.resolve()
                return
            }
            // 兼容层（如鸿蒙卓易通）没有外部存储 Provider、也没有可浏览目录的应用时，
            // 不再弹系统目录选择器（用户会误以为是「选择打开方式」），直接给出明确提示。
            invoke.reject("当前环境没有可用的文件管理器，无法打开目录。文件已保存在 下载/JC Shell")
        } catch (e: Exception) {
            // 前缀由 Rust 侧统一补，这里只回原始原因，避免「打开所在目录失败: 打开所在目录失败」
            invoke.reject(e.message ?: "系统文件管理器不可用")
        }
    }

    /** 公共 Download/JC Shell 中对应的可见目录；文件不在公共目录时顺带复制一份。 */
    private fun publicRevealDir(file: File): File? {
        val downloads = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            ?: return null
        val publicDir = File(downloads, "JC Shell")
        if (file.absolutePath.startsWith(publicDir.absolutePath + File.separator)) {
            return file.parentFile ?: publicDir
        }
        if (!file.isFile) return if (publicDir.isDirectory) publicDir else null
        val target = File(publicDir, file.name)
        if (target.isFile && target.length() == file.length()) return publicDir
        return try {
            val mime = try { resolveMime(file, "") } catch (_: Exception) { "application/octet-stream" }
            writePublicDownload(file, file.name, mime)
            publicDir
        } catch (_: Exception) {
            // 复制失败（如未授予存储权限、存储已满）时返回 null 让上层打开文件真正所在的私有目录，
            // 不能返回 publicDir（目录存在但里面没有这份文件，用户会以为打开了错误位置）。
            null
        }
    }

    /** 直接拉起文件管理器浏览指定目录；成功返回 true */
    private fun openDirectory(dir: File): Boolean {
        // Android 7+ 默认禁止把 file:// URI 跨进程暴露给其他应用（FileUriExposedException）；
        // MIUI 原生文件管理按 file:// 目录路径字符串定位目录（文档 URI 实测只落在根目录），
        // 这里关闭 file:// 的 StrictMode 崩溃开关，仅用于目录浏览。
        disableFileUriExposure()
        val isMiui = Build.MANUFACTURER.equals("xiaomi", ignoreCase = true) ||
            Build.BRAND.equals("redmi", ignoreCase = true)
        val managers = if (isMiui) {
            listOf(
                "com.mi.android.globalFileexplorer", "com.android.fileexplorer",
                "com.huawei.hidisk", "com.android.filemanager",
                "com.oplus.filemanager", "com.coloros.filemanager",
                "com.sec.android.app.myfiles", "com.mediatek.filemanager"
            )
        } else {
            listOf(
                "com.huawei.hidisk", "com.android.documentsui", "com.android.filemanager",
                "com.android.fileexplorer", "com.mi.android.globalFileexplorer",
                "com.oplus.filemanager", "com.coloros.filemanager",
                "com.sec.android.app.myfiles", "com.mediatek.filemanager"
            )
        }
        // 1) MIUI 原生文件管理：显式指定 FileActivity + file:// 目录路径。
        //    实测直达目标子目录并停留；而 MIUI DocumentsUI 收到 MIME_TYPE_DIR 起来后会立即 finish，
        //    startActivity 却不抛异常，表现为「闪一下回到文件互传页面」，所以 MIUI 上不再优先走 DocumentsUI。
        if (isMiui) {
            for (pkg in listOf("com.android.fileexplorer", "com.mi.android.globalFileexplorer")) {
                val fileActivity = Intent(Intent.ACTION_VIEW).apply {
                    setClassName(pkg, "$pkg.activity.FileActivity")
                    data = Uri.fromFile(File(dir.absolutePath))
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                if (tryStartActivity(fileActivity)) return true
                val tabActivity = Intent(Intent.ACTION_VIEW).apply {
                    setClassName(pkg, "$pkg.FileExplorerTabActivity")
                    data = Uri.fromFile(File(dir.absolutePath))
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                if (tryStartActivity(tabActivity)) return true
            }
        }
        // 2) 其他 ROM 文件管理器：SAF 文档目录 URI
        initialDocumentUri(dir)?.let { uri ->
            for (pkg in managers) {
                val view = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(uri, DocumentsContract.Document.MIME_TYPE_DIR)
                    setPackage(pkg)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                if (tryStartActivity(view)) return true
            }
        }
        // 3) 兜底：直接拉起常见文件管理器首页（能到「下载」目录），并提示文件位置
        for (pkg in managers) {
            val launch = try {
                activity.packageManager.getLaunchIntentForPackage(pkg)
            } catch (_: Exception) { null } ?: continue
            launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            if (tryStartActivity(launch)) {
                try {
                    Handler(Looper.getMainLooper()).post {
                        Toast.makeText(activity, "文件已保存在 下载/JC Shell", Toast.LENGTH_LONG).show()
                    }
                } catch (_: Exception) {
                }
                return true
            }
        }
        return false
    }

    private fun tryStartActivity(intent: Intent): Boolean = try {
        activity.startActivity(intent)
        true
    } catch (_: Exception) {
        false
    }

    private fun disableFileUriExposure() {
        try {
            android.os.StrictMode::class.java
                .getMethod("disableDeathOnFileUriExposure")
                .invoke(null)
        } catch (_: Exception) { }
    }

    /** 目录对应的外部存储文档 URI（供文件管理器定位 / INITIAL_URI 使用） */
    private fun initialDocumentUri(dir: File): Uri? {
        val authority = "com.android.externalstorage.documents"
        val providerAvailable = try {
            activity.packageManager.resolveContentProvider(authority, 0) != null
        } catch (_: Exception) { false }
        if (!providerAvailable) return null
        val root = Environment.getExternalStorageDirectory() ?: return null
        val path = dir.absolutePath
        if (!path.startsWith(root.absolutePath)) return null
        val relative = path
            .removePrefix(root.absolutePath)
            .trimStart(File.separatorChar)
            .replace(File.separatorChar, '/')
        val docId = if (relative.isBlank()) "primary:" else "primary:$relative"
        return DocumentsContract.buildDocumentUri(authority, docId)
    }

    @ActivityCallback
    fun onRevealPathPicked(invoke: Invoke, _result: ActivityResult) {
        invoke.resolve()
    }

    /**
     * 复制文件到系统剪贴板（ClipData URI）。先把文件对齐到公共下载目录，
     * 保证粘贴目标应用（文件管理器等）有权限读取；兼容层下部分应用可能不支持
     * URI 粘贴，此时至少剪贴板里有可分享的文件引用。
     */
    @Command
    fun copy_file_to_clipboard(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(RevealPathArgs::class.java)
            val src = File(args.path)
            if (!src.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
            val mime = try { resolveMime(src, "") } catch (_: Exception) { "*/*" }
            val uri = writePublicDownload(src, src.name, mime)
            val clipboard = activity.getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
            val clip = android.content.ClipData.newUri(activity.contentResolver, src.name, uri)
            clipboard.setPrimaryClip(clip)
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("复制文件失败: ${e.message}")
        }
    }

    /**
     * 转发文件到其他应用（微信 / QQ / 邮件等）：经 FileProvider 授权 content:// URI
     * 后拉起系统分享面板。私有目录文件先复制到 cache 再分享。
     */
    @Command
    fun share_file(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(ShareFileArgs::class.java)
            val src = File(args.path)
            if (!src.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
            val dir = File(activity.cacheDir, "lan-open").apply { mkdirs() }
            val dst = File(dir, src.name.replace(Regex("[^\\w.\\-]"), "_"))
            src.copyTo(dst, overwrite = true)
            val uri = FileProvider.getUriForFile(activity, "${activity.packageName}.fileprovider", dst)
            val mime = resolveMime(src, args.mime)
            val send = Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uri)
                putExtra(Intent.EXTRA_SUBJECT, src.name)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            // 给所有可能的接收应用授权（chooser 下无法预知用户选哪个）
            val targets = try {
                activity.packageManager.queryIntentActivities(send, PackageManager.MATCH_DEFAULT_ONLY)
            } catch (_: Exception) { emptyList() }
            for (info in targets) {
                activity.grantUriPermission(
                    info.activityInfo.packageName, uri, Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            }
            val chooser = Intent.createChooser(send, src.name).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            activity.startActivity(chooser)
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("转发文件失败: ${e.message}")
        }
    }

    /** 打开系统文件选择器，默认定位到手机内部存储（鸿蒙兼容层下即「我的设备」）。 */
    @Command
    fun pick_save_path(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(PickSavePathArgs::class.java)
            val name = args.defaultName.trim().ifEmpty { "JC Shell 文件" }
            val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = args.mime.ifBlank { "*/*" }
                putExtra(Intent.EXTRA_TITLE, name)
                // 指定起始位置为内部存储根，避免兼容层把用户带到设备根节点上层。
                // 鸿蒙兼容层若没有ExternalStorageProvider，盲目传 URI 会让系统文件管理器
                // 在点到「我的设备」时报「无法保存文档」，此时退回系统默认入口。
                val authority = "com.android.externalstorage.documents"
                val providerAvailable = try {
                    activity.packageManager.resolveContentProvider(authority, 0) != null
                } catch (_: Exception) { false }
                if (providerAvailable && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    putExtra(
                        "android.intent.extra.INITIAL_URI",
                        DocumentsContract.buildDocumentUri(authority, "primary:")
                    )
                }
            }
            startActivityForResult(invoke, intent, "onSavePathPicked")
        } catch (e: Exception) {
            invoke.reject("打开保存位置选择器失败: ${e.message}")
        }
    }

    @ActivityCallback
    fun onSavePathPicked(invoke: Invoke, result: ActivityResult) {
        val uri = if (result.resultCode == Activity.RESULT_OK) result.data?.data else null
        val output = JSObject()
        if (uri == null) output.put("cancelled", true)
        else output.put("uri", uri.toString())
        invoke.resolve(output)
    }

    /** 写入用户选择的位置；CREATE_DOCUMENT 已授予本次写入权限，无需申请存储权限。 */
    @Command
    fun save_to_uri(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(SaveUriArgs::class.java)
            val source = File(args.path)
            if (!source.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
            val uri = Uri.parse(args.uri)
            if (!uri.scheme.equals("content", ignoreCase = true)) {
                throw IllegalArgumentException("无效的保存位置")
            }
            // 部分鸿蒙兼容层的文件提供者不接受 "wt" 模式，失败时退回默认写模式
            val output = try {
                activity.contentResolver.openOutputStream(uri, "wt")
            } catch (_: Exception) {
                activity.contentResolver.openOutputStream(uri)
            } ?: activity.contentResolver.openOutputStream(uri)
                ?: throw IllegalStateException("无法写入所选位置")
            output.use { stream ->
                source.inputStream().use { input -> input.copyTo(stream) }
                stream.flush()
            }
            val result = JSObject()
            result.put("path", args.uri)
            invoke.resolve(result)
        } catch (e: Exception) {
            invoke.reject("保存到所选位置失败: ${e.message}")
        }
    }

    /**
     * 通过 MediaStore 把文件写入系统公共相册，而不是复制到应用私有目录 ——
     * 后者在系统相册 App 里根本看不到。
     *
     * 按 MIME 分流到对应的 MediaStore 集合：
     *  - image 开头 → Images（Pictures/JC Shell）
     *  - video 开头 → Video（Movies/JC Shell）。视频若插进 Images 集合，系统会按
     *    image 类 MIME 校验，直接抛 "expected MIME type under image 开头"。
     *  - 其余（音频 / 压缩包等）→ 公共 Download/JC Shell，不进相册集合。
     */
    /** 把视频写入 MediaStore.Videos，返回媒体库 URI（系统相册/播放器都能识别）。 */
    private fun insertVideoToMediaStore(src: File, displayName: String, mime: String): Uri {
        val resolver = activity.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.Video.Media.DISPLAY_NAME, displayName)
            put(MediaStore.Video.Media.MIME_TYPE, mime)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                put(MediaStore.Video.Media.RELATIVE_PATH, "${Environment.DIRECTORY_MOVIES}/JC Shell")
                put(MediaStore.Video.Media.IS_PENDING, 1)
            }
        }
        val uri = resolver.insert(MediaStore.Video.Media.EXTERNAL_CONTENT_URI, values)
            ?: throw IllegalStateException("无法创建视频相册条目")
        try {
            resolver.openOutputStream(uri).use { out ->
                if (out == null) throw IllegalStateException("无法写入视频相册")
                src.inputStream().use { it.copyTo(out) }
            }
        } catch (e: Exception) {
            resolver.delete(uri, null, null)
            throw e
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val done = ContentValues().apply { put(MediaStore.Video.Media.IS_PENDING, 0) }
            resolver.update(uri, done, null, null)
        }
        return uri
    }

    /** 手机端点视频直接交给系统播放器：先落到视频媒体库，再以视频通配类型打开媒体 URI。 */
    @Command
    fun play_video(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(SaveGalleryArgs::class.java)
            val src = File(args.path)
            if (!src.isFile) throw IllegalArgumentException("视频文件不存在: ${args.path}")
            val raw = resolveMime(src, args.mime)
            val mime = if (raw.startsWith("video/")) raw else "video/mp4"
            val displayName = args.name.ifBlank { src.name }
            ioExecutor.execute {
                val uri = try {
                    insertVideoToMediaStore(src, displayName, mime)
                } catch (error: Exception) {
                    invoke.reject("准备视频失败: ${error.message}")
                    return@execute
                }
                activity.runOnUiThread {
                    try {
                        val view = Intent(Intent.ACTION_VIEW).apply {
                            setDataAndType(uri, "video/*")
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        }
                        val resolved = resolverFor(view)
                        if (resolved == null) {
                            activity.startActivity(Intent.createChooser(view, displayName).apply {
                                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            })
                        } else {
                            resolved.activityInfo.packageName?.let {
                                activity.grantUriPermission(it, uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            }
                            activity.startActivity(view)
                        }
                        invoke.resolve(JSObject().apply { put("uri", uri.toString()) })
                    } catch (error: Exception) {
                        invoke.reject("播放视频失败: ${error.message}")
                    }
                }
            }
        } catch (e: Exception) {
            invoke.reject("播放视频失败: ${e.message}")
        }
    }

    @Command
    fun scan_qr(invoke: Invoke) {
        activity.runOnUiThread {
            try {
                startActivityForResult(invoke, Intent(activity, QrScannerActivity::class.java), "onQrScanned")
            } catch (error: Exception) {
                invoke.reject("无法打开扫码页: ${error.message}")
            }
        }
    }

    @ActivityCallback
    fun onQrScanned(invoke: Invoke, result: ActivityResult) {
        val content = result.data?.getStringExtra(QrScannerActivity.CONTENT)
        if (result.resultCode == Activity.RESULT_OK && !content.isNullOrBlank()) {
            invoke.resolve(JSObject().apply { put("content", content) })
        } else {
            invoke.reject(result.data?.getStringExtra(QrScannerActivity.ERROR) ?: "cancel")
        }
    }

    /** 原生播放器与主界面同进程，直接读取源文件。 */
    @Command
    fun play_video_in_app(invoke: Invoke) {
        activity.runOnUiThread {
            try {
                val args = invoke.parseArgs(SaveGalleryArgs::class.java)
                val source = File(args.path)
                val uri = Uri.fromFile(source)
                val intent = Intent(activity, VideoPlayerActivity::class.java).apply {
                    putExtra(VideoPlayerActivity.EXTRA_URI, uri.toString())
                    putExtra(VideoPlayerActivity.EXTRA_NAME, args.name.ifBlank { source.name })
                }
                activity.startActivity(intent)
                invoke.resolve(JSObject().apply { put("uri", uri.toString()) })
            } catch (error: Exception) {
                invoke.reject("应用内播放视频失败: ${error.message}")
            }
        }
    }

    /** 把 src 写入公共 Download/JC Shell，返回该文件的公开 URI */
    private fun writePublicDownload(src: File, displayName: String, mime: String): Uri {
        val resolver = activity.contentResolver
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, displayName)
                put(MediaStore.Downloads.MIME_TYPE, mime)
                put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/JC Shell")
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val target = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: throw IllegalStateException("无法创建下载条目")
            try {
                resolver.openOutputStream(target)?.use { out ->
                    src.inputStream().use { it.copyTo(out) }
                } ?: throw IllegalStateException("无法写入下载文件")
            } catch (e: Exception) {
                resolver.delete(target, null, null)
                throw e
            }
            val done = ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }
            resolver.update(target, done, null, null)
            return target
        }
        val dir = File(
            Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS),
            "JC Shell"
        ).apply { mkdirs() }
        val dst = File(dir, displayName)
        src.copyTo(dst, overwrite = true)
        return Uri.fromFile(dst)
    }

    /**
     * 把收到的非图片文件写入公共 Download/JC Shell 目录（系统文件管理器可见）。
     * Android 10+ 走 MediaStore.Downloads 分区存储，无需存储权限；9 及以下直接写公共下载目录。
     */
    @Command
    fun save_to_downloads(invoke: Invoke) {
        if (needsLegacyWritePermission()) {
            requestPermissionForAlias("storageWrite", invoke, "onSaveDownloadsStorageResult")
            return
        }
        doSaveToDownloads(invoke)
    }

    @PermissionCallback
    fun onSaveDownloadsStorageResult(invoke: Invoke) {
        if (needsLegacyWritePermission()) {
            invoke.reject("未授予存储权限，无法写入下载目录。请在系统弹窗中允许「存储」权限，或到 设置 → 应用管理 → JC Shell → 权限管理 中开启存储权限")
        } else {
            doSaveToDownloads(invoke)
        }
    }

    private fun doSaveToDownloads(invoke: Invoke) {
        val args = runCatching { invoke.parseArgs(SaveGalleryArgs::class.java) }.getOrElse {
            invoke.reject("保存到下载目录失败: 参数解析失败")
            return
        }
        ioExecutor.execute {
            try {
                val src = File(args.path)
                if (!src.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
                val displayName = args.name.ifBlank { src.name }
                val mime = resolveMime(src, args.mime.ifBlank { "application/octet-stream" })
                val uri = writePublicDownload(src, displayName, mime)
                val result = JSObject()
                result.put("path", uri.toString())
                Handler(Looper.getMainLooper()).post { invoke.resolve(result) }
            } catch (e: Exception) {
                Handler(Looper.getMainLooper()).post {
                    invoke.reject("保存到下载目录失败: ${e.message}")
                }
            }
        }
    }

    private fun needsLegacyWritePermission(): Boolean =
        Build.VERSION.SDK_INT <= Build.VERSION_CODES.P &&
            ContextCompat.checkSelfPermission(activity, android.Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
            PackageManager.PERMISSION_GRANTED

    /**
     * 把图片/视频写入系统相册（MediaStore.Images / MediaStore.Video），返回该条目的 content:// URI。
     * Android 10+ 走分区存储，无需任何存储权限；9 及以下需先取得 WRITE_EXTERNAL_STORAGE 运行时权限，
     * 写公共相册目录后触发媒体扫描。
     */
    @Command
    fun save_to_gallery(invoke: Invoke) {
        if (needsLegacyWritePermission()) {
            requestPermissionForAlias("storageWrite", invoke, "onSaveGalleryStorageResult")
            return
        }
        doSaveToGallery(invoke)
    }

    @PermissionCallback
    fun onSaveGalleryStorageResult(invoke: Invoke) {
        if (needsLegacyWritePermission()) {
            invoke.reject("未授予存储权限，无法保存到相册。请在系统弹窗中允许「存储」权限，或到 设置 → 应用管理 → JC Shell → 权限管理 中开启存储权限")
        } else {
            doSaveToGallery(invoke)
        }
    }

    private fun doSaveToGallery(invoke: Invoke) {
        val args = runCatching { invoke.parseArgs(SaveGalleryArgs::class.java) }.getOrElse {
            invoke.reject("保存到相册失败: 参数解析失败")
            return
        }
        ioExecutor.execute {
            try {
                val src = File(args.path)
                if (!src.isFile) throw IllegalArgumentException("文件不存在: ${args.path}")
                val displayName = args.name.ifBlank { src.name }
                val mime = resolveMime(src, args.mime)
                val uri = writePublicMedia(src, displayName, mime)
                val result = JSObject()
                result.put("path", uri.toString())
                Handler(Looper.getMainLooper()).post { invoke.resolve(result) }
            } catch (e: Exception) {
                Handler(Looper.getMainLooper()).post {
                    invoke.reject("保存到相册失败: ${e.message}")
                }
            }
        }
    }

    /** 把 src 写入公共相册目录（图片 Pictures/JC Shell、视频 Movies/JC Shell），返回公开 URI */
    private fun writePublicMedia(src: File, displayName: String, rawMime: String): Uri {
        val extMime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(src.extension.lowercase()).orEmpty()
        // 防止视频因调用方兜底传了 image/jpeg 被写进 Pictures 目录：以扩展名探测出的 video/* 兜底纠正
        val isVideo = rawMime.startsWith("video/") || extMime.startsWith("video/")
        val mime = when {
            isVideo && rawMime.startsWith("video/") -> rawMime
            isVideo && extMime.isNotBlank() -> extMime
            isVideo -> "video/mp4"
            rawMime.startsWith("image/") -> rawMime
            extMime.isNotBlank() -> extMime
            else -> "image/jpeg"
        }
        val collection = if (isVideo) {
            MediaStore.Video.Media.EXTERNAL_CONTENT_URI
        } else {
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI
        }
        val baseDir = if (isVideo) Environment.DIRECTORY_MOVIES else Environment.DIRECTORY_PICTURES
        val resolver = activity.contentResolver
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, displayName)
                put(MediaStore.MediaColumns.MIME_TYPE, mime)
                put(MediaStore.MediaColumns.RELATIVE_PATH, "$baseDir/JC Shell")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val target = resolver.insert(collection, values)
                ?: throw IllegalStateException("无法创建相册条目")
            try {
                resolver.openOutputStream(target)?.use { out ->
                    src.inputStream().use { it.copyTo(out) }
                } ?: throw IllegalStateException("无法写入相册文件")
            } catch (e: Exception) {
                resolver.delete(target, null, null)
                throw e
            }
            val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
            resolver.update(target, done, null, null)
            return target
        }
        val dir = File(Environment.getExternalStoragePublicDirectory(baseDir), "JC Shell").apply { mkdirs() }
        val dst = File(dir, displayName)
        src.copyTo(dst, overwrite = true)
        // 旧系统靠媒体扫描把文件登记进相册，否则文件管理器可见但相册不显示
        MediaScannerConnection.scanFile(activity, arrayOf(dst.absolutePath), arrayOf(mime), null)
        return Uri.fromFile(dst)
    }

    /**
     * 读取系统底部导航 insets，区分全面屏手势与传统三键导航栏。
     * edge-to-edge 下 WebView 铺满整屏，JS 侧量不到导航栏高度，只能由原生读取。
     * 传统三键栏在 navigationBars().bottom 上有明确高度（约 48dp）；手势屏该值通常为 0。
     */
    @Command
    fun navigation_insets(invoke: Invoke) {
        val result = JSObject()
        try {
            val decor = activity.window?.decorView
            val insets = decor?.let { ViewCompat.getRootWindowInsets(it) }
            val density = activity.resources.displayMetrics.density
            val navPx = insets?.getInsets(WindowInsetsCompat.Type.navigationBars())?.bottom ?: 0
            val gesturePx = insets?.getInsets(WindowInsetsCompat.Type.systemGestures())?.bottom ?: 0
            val navDp = if (density > 0f) navPx / density else 0f
            result.put("bottomDp", navDp.toDouble())
            result.put("gestureDp", (if (density > 0f) gesturePx / density else 0f).toDouble())
            result.put("traditional", navDp >= 32f)
        } catch (e: Exception) {
            result.put("bottomDp", 0.0)
            result.put("gestureDp", 0.0)
            result.put("traditional", false)
        }
        invoke.resolve(result)
    }

    @Command
    fun installation_id(invoke: Invoke) {
        val id = Settings.Secure.getString(activity.contentResolver, Settings.Secure.ANDROID_ID).orEmpty()
        if (id.isNotBlank()) setRustInstallationId(id)
        val result = JSObject()
        result.put("id", id)
        invoke.resolve(result)
    }

    @Command
    fun set_badge(invoke: Invoke) {
        val args = invoke.parseArgs(BadgeArgs::class.java)
        LanBadge.setCount(activity, args.count)
        invoke.resolve()
    }

    /** 移动端系统级消息通知（WebView 的 Web Notification 在后台不可靠，走原生） */
    @Command
    fun show_notification(invoke: Invoke) {
        try {
            if (LanNotifications.isAppForeground(activity)) {
                invoke.resolve()
                return
            }
            val args = invoke.parseArgs(NotifyArgs::class.java)
            if (!LanNotifications.permissionGranted(activity)) {
                invoke.reject("通知权限未开启")
                return
            }
            LanNotifications.post(activity, args.title, args.body, args.deepLink, args.deepLink.hashCode())
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("发送通知失败: ${e.message}")
        }
    }

    @Command
    fun notification_status(invoke: Invoke) {
        val result = JSObject()
        LanNotifications.status(activity).forEach { (key, value) -> result.put(key, value) }
        invoke.resolve(result)
    }

    @Command
    fun open_notification_settings(invoke: Invoke) {
        val args = invoke.parseArgs(NotificationSettingsArgs::class.java)
        val intent = when {
            args.dnd -> Intent(Settings.ACTION_SOUND_SETTINGS)
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.O -> Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, activity.packageName)
            else -> Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                .setData(Uri.parse("package:${activity.packageName}"))
        }
        intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        activity.startActivity(intent)
        invoke.resolve()
    }

    /**
     * 首次启动申请后台运行所需权限：通知权限（Android 13+）与电池优化白名单。
     * 前台服务已经持有 WakeLock，但被电池优化杀掉时 UDP 心跳会中断，
     * 导致切后台后收不到消息，因此必须让用户把 App 加入白名单。
     */
    @Command
    fun request_background(invoke: Invoke) {
        if (!backgroundNotificationsGranted()) {
            requestPermissionForAlias("notifications", invoke, "onBackgroundNotificationResult")
            return
        }
        continueBackgroundSetup(invoke)
    }

    @PermissionCallback
    fun onBackgroundNotificationResult(invoke: Invoke) {
        if (!backgroundNotificationsGranted()) {
            val result = JSObject()
            result.put("done", false)
            result.put("notificationsGranted", false)
            invoke.resolve(result)
            return
        }
        continueBackgroundSetup(invoke)
    }

    @PermissionCallback
    fun onBackgroundStorageResult(invoke: Invoke) {
        val storageDenied = Build.VERSION.SDK_INT in Build.VERSION_CODES.M..32 &&
            (ContextCompat.checkSelfPermission(activity, android.Manifest.permission.READ_EXTERNAL_STORAGE)
                != PackageManager.PERMISSION_GRANTED)
        if (storageDenied) {
            val result = JSObject()
            result.put("done", false)
            result.put("notificationsGranted", backgroundNotificationsGranted())
            invoke.resolve(result)
            return
        }
        continueBackgroundSetup(invoke)
    }

    private fun backgroundNotificationsGranted(): Boolean {
        val nm = activity.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        return nm.areNotificationsEnabled() &&
            (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                ContextCompat.checkSelfPermission(activity, android.Manifest.permission.POST_NOTIFICATIONS)
                == PackageManager.PERMISSION_GRANTED)
    }

    @Command
    fun open_autostart_settings(invoke: Invoke) {
        val candidates = listOf(
            Intent().setClassName(
                "com.miui.securitycenter",
                "com.miui.permcenter.autostart.AutoStartManagementActivity"
            ),
            Intent("miui.intent.action.APP_PERM_EDITOR").setClassName(
                "com.miui.securitycenter",
                "com.miui.permcenter.permissions.PermissionsEditorActivity"
            ).putExtra("extra_pkgname", activity.packageName),
            Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS)
                .setData(Uri.parse("package:${activity.packageName}"))
        )
        for (intent in candidates) {
            try {
                intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                activity.startActivity(intent)
                invoke.resolve()
                return
            } catch (_: Exception) { }
        }
        invoke.reject("无法打开自启动设置页")
    }

    private fun continueBackgroundSetup(invoke: Invoke) {
        val result = JSObject()
        try {
            if (Build.VERSION.SDK_INT in Build.VERSION_CODES.M..32 &&
                ContextCompat.checkSelfPermission(
                    activity, android.Manifest.permission.READ_EXTERNAL_STORAGE
                ) != PackageManager.PERMISSION_GRANTED
            ) {
                requestPermissionForAlias("galleryLegacy", invoke, "onBackgroundStorageResult")
                return
            }
            val pm = activity.getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (pm != null && !pm.isIgnoringBatteryOptimizations(activity.packageName)) {
                val intent = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS).apply {
                    data = Uri.parse("package:${activity.packageName}")
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                activity.startActivity(intent)
            }
            // 立即确保原生离线接收器（独立进程）已拉起，覆盖 App 冷启动后用户直接进入设置页的场景。
            val prefs = activity.getSharedPreferences("jc_lan_keepalive", Context.MODE_PRIVATE)
            val sharedDir = prefs.getString("shared_dir", "").orEmpty()
                .ifBlank { LanUiState.sharedDir(activity) }
            val serviceIntent = Intent(activity, LanKeepaliveService::class.java).apply {
                action = LanKeepaliveService.ACTION_START
                putExtra(LanKeepaliveService.EXTRA_SHARED_DIR, sharedDir)
                putExtra(LanKeepaliveService.EXTRA_HTTP_PORT, LanKeepaliveService.DEFAULT_NATIVE_PORT)
            }
            runCatching { ContextCompat.startForegroundService(activity, serviceIntent) }

            val batteryIgnored = pm?.isIgnoringBatteryOptimizations(activity.packageName) ?: true
            result.put("done", true)
            result.put("notificationsGranted", backgroundNotificationsGranted())
            result.put("batteryOptimizationIgnored", batteryIgnored)
            result.put("isMiui", Build.MANUFACTURER.equals("xiaomi", ignoreCase = true) ||
                Build.BRAND.equals("redmi", ignoreCase = true) ||
                !getSystemProperty("ro.miui.ui.version.name").isNullOrBlank())
            invoke.resolve(result)
        } catch (e: Exception) {
            result.put("done", false)
            result.put("notificationsGranted", backgroundNotificationsGranted())
            invoke.resolve(result)
        }
    }

    private fun getSystemProperty(key: String): String? = try {
        val clazz = Class.forName("android.os.SystemProperties")
        val method = clazz.getMethod("get", String::class.java)
        method.invoke(null, key) as? String
    } catch (_: Exception) { null }

    /** 按需请求权限：直接弹系统授权框 */
    @Command
    fun request_permission(invoke: Invoke) {
        val args = invoke.parseArgs(PermissionArgs::class.java)
        val alias = when (args.kind) {
            // Android 13+ 走系统照片选择器（ACTION_PICK_IMAGES），临时授权即可，
            // 不需要 READ_MEDIA_IMAGES，也不会出现「文件/相册」或「部分照片」选择框。
            "gallery" -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                invoke.resolve()
                return
            } else "galleryLegacy"
            "camera" -> "camera"
            "notifications" -> "notifications"
            else -> {
                invoke.reject("未知权限类型: ${args.kind}")
                return
            }
        }
        requestPermissionForAlias(alias, invoke, "onPermissionResult")
        // 记下「已经问过系统框」：之后再判断「能不能再弹」就要看 shouldShowRequestPermissionRationale
        if (alias == "camera") {
            runCatching {
                activity.getSharedPreferences("jc_camera_perm", Activity.MODE_PRIVATE)
                    .edit().putBoolean("asked", true).apply()
            }
        }
    }

    /**
     * 还原 WebView 的背景色。
     *
     * barcode-scanner 的 windowed 模式会把 WebView 背景设成透明（好让相机画面透出来），
     * 但它结束后**不还原**。透明背景留在那里，之后只要有一帧没绘制（从桌面/播放器回来），
     * 用户看到的就是整屏黑 —— 只能杀进程。所以扫码结束/退出时必须显式调一次本命令。
     */
    @Command
    fun restore_webview_bg(invoke: Invoke) {
        try {
            Handler(Looper.getMainLooper()).post {
                runCatching {
                    val root = activity.window?.decorView as? android.view.ViewGroup
                    findWebView(root)?.setBackgroundColor(Color.parseColor("#FF1E1E1E"))
                }
            }
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("还原 WebView 背景失败: ${e.message}")
        }
    }

    private fun findWebView(v: android.view.View?): android.webkit.WebView? {
        if (v is android.webkit.WebView) return v
        if (v is android.view.ViewGroup) {
            for (i in 0 until v.childCount) {
                findWebView(v.getChildAt(i))?.let { return it }
            }
        }
        return null
    }

    /**
     * 相机权限的真实状态。
     *
     * 为什么要单独一条命令：扫码页必须能区分「从没申请过」「用户拒绝过」「被永久拒绝」
     * 三种情况，否则只能干等或反复弹一个不会出现的系统框。
     * `shouldShowRequestPermissionRationale` 在「从没问过」和「永久拒绝」时都是 false，
     * 所以额外用 SharedPreferences 记一个「问过没有」的标记。
     */
    @Command
    fun camera_state(invoke: Invoke) {
        try {
            val ctx = activity.applicationContext
            val granted = ContextCompat.checkSelfPermission(
                ctx, android.Manifest.permission.CAMERA
            ) == PackageManager.PERMISSION_GRANTED
            val prefs = activity.getSharedPreferences("jc_camera_perm", Activity.MODE_PRIVATE)
            val asked = prefs.getBoolean("asked", false)
            val canAsk = !granted && (
                !asked || ActivityCompat.shouldShowRequestPermissionRationale(
                    activity, android.Manifest.permission.CAMERA
                )
                )
            val out = JSObject()
            out.put("granted", granted)
            out.put("asked", asked)
            out.put("canAskAgain", canAsk)
            out.put("hasCamera", activity.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY))
            invoke.resolve(out)
        } catch (e: Exception) {
            invoke.reject("读取相机权限状态失败: ${e.message}")
        }
    }

    /**
     * 打开本应用的系统设置页。
     * 相机权限被用户「拒绝且不再询问」后，系统不会再弹框，只能由用户去设置里打开；
     * 插件自带的 openAppSettings 走的是 barcode-scanner 的 Activity，鸿蒙上不一定能起，
     * 这里用最通用的 ACTION_APPLICATION_DETAILS_SETTINGS，失败再退到设置首页。
     */
    @Command
    fun open_app_settings(invoke: Invoke) {
        try {
            val detail = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
                data = Uri.fromParts("package", activity.packageName, null)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            try {
                activity.startActivity(detail)
            } catch (_: Exception) {
                activity.startActivity(
                    Intent(Settings.ACTION_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                )
            }
            invoke.resolve()
        } catch (e: Exception) {
            invoke.reject("打开系统设置失败: ${e.message}")
        }
    }

    @PermissionCallback
    fun onPermissionResult(invoke: Invoke) {
        val result = JSObject()
        result.put("done", true)
        invoke.resolve(result)
    }

    /**
     * 直接打开系统相册/媒体选择器。
     *
     * includeVideo = true 时改用 ACTION_GET_CONTENT + EXTRA_MIME_TYPES 同时放行图片与视频：
     * Android 13 的官方照片选择器（ACTION_PICK_IMAGES）只认单一 MIME，无法混合。
     * 系统若装了照片选择器（14+ 或 Play 商店的 SE 扩展）会自动接管这个 Intent，
     * 仍然是网格相册；否则落到文件选择器，至少能选到视频。
     */
    @Command
    fun pick_images(invoke: Invoke) {
        val args = runCatching { invoke.parseArgs(PickImagesArgs::class.java) }.getOrNull()
        val includeVideo = args?.includeVideo == true
        activity.runOnUiThread {
            val intent = when {
                includeVideo -> buildMixedMediaIntent()
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU -> {
                    Intent(MediaStore.ACTION_PICK_IMAGES).apply {
                        type = "image/*"
                        putExtra(MediaStore.EXTRA_PICK_IMAGES_MAX, 10)
                    }
                }
                else -> buildLegacyPickIntent()
            }
            try {
                startActivityForResult(invoke, intent, "onPickedImages")
            } catch (_: android.content.ActivityNotFoundException) {
                try {
                    startActivityForResult(invoke, Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                        type = if (includeVideo) "*/*" else "image/*"
                        addCategory(Intent.CATEGORY_OPENABLE)
                        putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                        if (includeVideo) {
                            putExtra(Intent.EXTRA_MIME_TYPES, arrayOf("image/*", "video/*"))
                        }
                    }, "onPickedImages")
                } catch (error: Exception) {
                    invoke.reject("无法打开系统相册: ${error.message}")
                }
            } catch (error: Exception) {
                invoke.reject("无法打开系统相册: ${error.message}")
            }
        }
    }

    /** 图片 + 视频混合选择：GET_CONTENT 是唯一被所有 ROM 支持的混合入口。 */
    private fun buildMixedMediaIntent(): Intent {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            // Android 12 及以下 ACTION_GET_CONTENT + */* 会被文件管理器接管而不是相册；
            // 显式指定系统相册处理 ACTION_PICK（MIUI PickGalleryActivity 支持图片/视频网格）。
            val gallery = Intent(Intent.ACTION_PICK, MediaStore.Images.Media.EXTERNAL_CONTENT_URI).apply {
                type = "*/*"
                putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                putExtra(Intent.EXTRA_MIME_TYPES, arrayOf("image/*", "video/*"))
            }
            galleryPackage(gallery)?.let {
                gallery.setPackage(it)
                return gallery
            }
        }
        return Intent(Intent.ACTION_GET_CONTENT).apply {
            type = "*/*"
            addCategory(Intent.CATEGORY_OPENABLE)
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            putExtra(Intent.EXTRA_MIME_TYPES, arrayOf("image/*", "video/*"))
        }
    }

    /** 拍照落盘的目标路径：Activity 回调时用来校验文件是否真的写出来了 */
    private var pendingPhotoPath: String? = null

    /**
     * 调起系统相机拍照，返回缓存文件路径。
     *
     * 为什么不走 WebView 的 <input capture>：Android 版 wry 的 onShowFileChooser
     * 只按 accept 过滤、忽略 capture 语义，结果永远弹相册；只有原生
     * ACTION_IMAGE_CAPTURE 才能真正打开相机。
     */
    @Command
    fun capture_photo(invoke: Invoke) {
        activity.runOnUiThread {
            try {
                val dir = File(activity.cacheDir, "jc-camera").apply { mkdirs() }
                val stamp = java.text.SimpleDateFormat("yyyyMMdd_HHmmss", java.util.Locale.US)
                    .format(java.util.Date())
                val dst = File(dir, "IMG_$stamp.jpg")
                val uri = FileProvider.getUriForFile(
                    activity, "${activity.packageName}.fileprovider", dst
                )
                val intent = Intent(MediaStore.ACTION_IMAGE_CAPTURE).apply {
                    putExtra(MediaStore.EXTRA_OUTPUT, uri)
                    addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
                    addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                // 有些 ROM（鸿蒙兼容层）受包可见性影响，resolveActivity 会误报 null；
                // 只要设备声明了相机硬件就照常尝试启动，避免无谓地把用户挡回去
                if (intent.resolveActivity(activity.packageManager) == null &&
                    !activity.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
                ) {
                    invoke.reject("未找到可用的相机应用")
                    return@runOnUiThread
                }
                // 部分 ROM（EMUI/MIUI）不做隐式授权，必须显式把写权限授给相机应用
                runCatching {
                    activity.packageManager.queryIntentActivities(intent, 0).forEach { info ->
                        activity.grantUriPermission(
                            info.activityInfo.packageName, uri,
                            Intent.FLAG_GRANT_WRITE_URI_PERMISSION or Intent.FLAG_GRANT_READ_URI_PERMISSION
                        )
                    }
                }
                pendingPhotoPath = dst.absolutePath
                startActivityForResult(invoke, intent, "onPhotoCaptured")
            } catch (e: Exception) {
                invoke.reject("打开相机失败: ${e.message}")
            }
        }
    }

    @ActivityCallback
    fun onPhotoCaptured(invoke: Invoke, result: ActivityResult) {
        val path = pendingPhotoPath
        pendingPhotoPath = null
        if (result.resultCode != Activity.RESULT_OK) {
            // 用户取消：清掉预建的 0 字节空壳，避免 cacheDir 越积越多
            path?.let { runCatching { File(it).delete() } }
            invoke.reject("cancel")
            return
        }
        val file = path?.let { File(it) }
        if (file == null || !file.exists() || file.length() <= 0L) {
            invoke.reject("拍照未返回图片")
            return
        }
        invoke.resolve(JSObject().apply {
            put("name", file.name)
            put("path", file.absolutePath)
        })
    }

    /**
     * 旧版本 Android（< 13）的选图 Intent。
     *
     * 关键点：MIUI / EMUI 等 ROM 会把「ACTION_PICK + content://media/... + image 类型」
     * 默认路由到「文件管理」（实测 MIX 2/Android 9 默认处理者是
     * com.android.fileexplorer，图库只是候选之一）。因此这里在已安装应用中
     * 优先挑相册类包（gallery / photos / album）并显式 setPackage，
     * 保证弹出的是系统相册而不是文件管理器；找不到时才交给系统默认处理。
     */
    private fun buildLegacyPickIntent(): Intent {
        val intent = Intent(Intent.ACTION_PICK, MediaStore.Images.Media.EXTERNAL_CONTENT_URI).apply {
            type = "image/*"
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        }
        galleryPackage(intent)?.let { intent.setPackage(it) }
        return intent
    }

    /** 查询能处理该 Intent 的相册类应用包名（优先 gallery/photos/album） */
    private fun galleryPackage(intent: Intent): String? {
        return try {
            activity.packageManager.queryIntentActivities(intent, 0)
                .map { it.activityInfo.packageName }
                .distinct()
                .firstOrNull { pkg ->
                    val p = pkg.lowercase()
                    p.contains("gallery") || p.contains("photos") || p.contains("album")
                }
        } catch (_: Exception) {
            null
        }
    }

    @ActivityCallback
    fun onPickedImages(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("cancel")
            return
        }
        val uris = mutableListOf<Uri>()
        result.data?.clipData?.let { clip ->
            for (i in 0 until clip.itemCount) uris.add(clip.getItemAt(i).uri)
        } ?: result.data?.data?.let { uris.add(it) }

        // 读流 + 写缓存不能在主线程做：大图会卡住 WebView 甚至触发 ANR。
        // 这里主线程只解析 URI，重 IO 全部丢到后台线程池，完成后再回主线程 resolve。
        ioExecutor.execute {
            try {
                val array = org.json.JSONArray()
                val dir = File(activity.cacheDir, "lan-send").apply { mkdirs() }
                for (uri in uris) {
                    val name = runCatching { displayNameOf(uri) }.getOrNull().orEmpty()
                    // 视频和图片共用这条落盘逻辑；拿不到显示名时按 MIME 给合理兜底名，
                    // 否则视频会被命名成 .jpg，发送端 MIME 判定跟着出错
                    val isVideo = (activity.contentResolver.getType(uri) ?: "").startsWith("video/")
                    val (dst, finalName) = uniqueCacheFile(
                        dir, name, if (isVideo) "视频.mp4" else "图片.jpg"
                    )
                    val copied = try {
                        activity.contentResolver.openInputStream(uri)?.use { input ->
                            java.io.FileOutputStream(dst).use { out -> input.copyTo(out, 64 * 1024) }
                        } != null
                    } catch (_: Exception) {
                        false
                    }
                    if (!copied) continue
                    val item = JSObject()
                    item.put("name", finalName)
                    item.put("path", dst.absolutePath)
                    // 兼容旧版字段，但置空避免大字符串拖慢 IPC。
                    item.put("data", "")
                    array.put(item)
                }
                val payload = JSObject()
                payload.put("images", array)
                Handler(Looper.getMainLooper()).post { invoke.resolve(payload) }
            } catch (e: Exception) {
                Handler(Looper.getMainLooper()).post {
                    invoke.reject("读取相册图片失败: ${e.message}")
                }
            }
        }
    }

    /** 缓存/发送名统一短命名：保留原文件名和中文，重名时才追加 (1)/(2)。 */
    private fun uniqueCacheFile(dir: java.io.File, sourceName: String, fallback: String): Pair<java.io.File, String> {
        val illegal = Regex("[<>:\"|?*/\\\\]")
        val raw = sourceName.trim().ifBlank { fallback }
        val cleaned = raw.replace(illegal, "_").trim('.').ifBlank { fallback }.take(120)
        val dot = cleaned.lastIndexOf('.')
        val (base, ext) = if (dot > 0) cleaned.substring(0, dot) to cleaned.substring(dot) else cleaned to ""
        var target = java.io.File(dir, cleaned)
        var n = 1
        while (target.exists()) {
            target = java.io.File(dir, "$base($n)$ext")
            n++
        }
        return target to target.name
    }

    private fun displayNameOf(uri: Uri): String {
        activity.contentResolver.query(
            uri, arrayOf(MediaStore.Images.Media.DISPLAY_NAME), null, null, null
        )?.use { cursor ->
            val idx = cursor.getColumnIndex(MediaStore.Images.Media.DISPLAY_NAME)
            if (idx >= 0 && cursor.moveToFirst()) {
                val name = cursor.getString(idx)
                if (!name.isNullOrBlank()) return name
            }
        }
        return ""
    }
}
