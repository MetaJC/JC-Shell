// Copyright 2024-2026 OpenJC (https://www.openjc.cc)
// SPDX-License-Identifier: Apache-2.0 OR MIT
package app.tauri.lankeepalive

import android.app.Activity
import android.content.Intent
import android.content.pm.ActivityInfo
import android.graphics.Color
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.media.MediaPlayer
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.MediaStore.Video
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.SeekBar
import android.widget.TextView
import android.widget.Toast
import android.widget.VideoView
import androidx.core.content.FileProvider
import java.io.File

/**
 * 应用内视频预览：系统 MediaPlayer/VideoView 解码，界面属于 JC Shell 自身。
 *
 * 交互参照系统相册式播放器：
 *  - 左上角仅一个小 X 关闭按钮（无标题、无按钮边框）；
 *  - 点按视频任意位置（按钮除外）切换播放/暂停，并呼出控制条；
 *  - 底部为 时间 + 进度条 + 右下角操作按钮（横竖屏 / 下载 / 分享）；
 *  - 不使用系统 MediaController（去掉其上的后退 / 暂停 / 前进三按钮）。
 */
class VideoPlayerActivity : Activity() {
    companion object {
        const val EXTRA_URI = "jc_video_uri"
        const val EXTRA_NAME = "jc_video_name"
        private const val AUTO_HIDE_MS = 3000L
    }

    private var video: VideoView? = null
    private var controlsPanel: View? = null
    private var controlsActionRow: LinearLayout? = null
    private var rotateBtn: View? = null
    /** 横竖屏按钮上的"全屏显示"文字：横屏时隐藏，只留图标 */
    private var rotateLabel: TextView? = null
    private var stageRoot: View? = null
    private var centerIndicator: ImageView? = null
    private var timeText: TextView? = null
    private var seekBar: SeekBar? = null
    /** 视频画面宽高比，用于把悬浮按钮贴到画面底边 */
    private var videoAspect = 0f

    private lateinit var sourceUri: Uri
    private var sourceName: String = "视频"
    private var rotated = false
    private var seeking = false

    private val uiHandler = Handler(Looper.getMainLooper())
    private val hideControls = Runnable { hideControls() }
    private val pollProgress = object : Runnable {
        override fun run() {
            syncProgress()
            uiHandler.postDelayed(this, 500)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        // 整屏纯黑背景：窗口与系统栏一并置黑，避免底部露出浅色遮罩
        window.statusBarColor = Color.BLACK
        window.navigationBarColor = Color.BLACK
        window.setBackgroundDrawable(ColorDrawable(Color.BLACK))

        val uriString = intent.getStringExtra(EXTRA_URI)
        if (uriString.isNullOrBlank()) {
            Toast.makeText(this, "视频地址无效", Toast.LENGTH_SHORT).show()
            finish()
            return
        }
        sourceUri = Uri.parse(uriString)
        sourceName = intent.getStringExtra(EXTRA_NAME) ?: "视频"

        val root = FrameLayout(this).apply {
            setBackgroundColor(0xFF000000.toInt())
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        }

        // 视频铺满舞台，内容按 FIT 缩放并在舞台内居中（不裁剪、不贴顶）
        val videoView = VideoView(this).apply {
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT,
                Gravity.CENTER
            )
            if (sourceUri.scheme == "file") setVideoPath(sourceUri.path) else setVideoURI(sourceUri)
            requestFocus()
        }
        root.addView(videoView)
        video = videoView

        // 左上角：小 X 关闭，纯图标、无背景框、无边框
        val closeBtn = makeIconButton(R.drawable.ic_vp_close, 36)
        closeBtn.setBackgroundColor(0x55000000.toInt())
        val closeParams = FrameLayout.LayoutParams(dp(36), dp(36), Gravity.TOP or Gravity.START).apply {
            leftMargin = dp(12)
            topMargin = dp(12)
        }
        closeBtn.layoutParams = closeParams
        closeBtn.setOnClickListener { finish() }
        root.addView(closeBtn)

        // 居中大播放/暂停提示（暂停时显示三角）
        centerIndicator = ImageView(this).apply {
            setImageResource(R.drawable.ic_vp_play)
            isClickable = true
            setOnClickListener { togglePlayPause() }
            layoutParams = FrameLayout.LayoutParams(dp(64), dp(64), Gravity.CENTER)
        }
        root.addView(centerIndicator)

        // 横竖屏切换：竖屏时在画面下方居中，圆角框内为图标 + “全屏显示”
        val rotateControl = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = GradientDrawable().apply {
                cornerRadius = dp(18).toFloat()
                setColor(0x33FFFFFF)
            }
            setPadding(dp(12), dp(6), dp(12), dp(6))
            isClickable = true
            setOnClickListener { toggleRotate() }
            visibility = View.GONE
            layoutParams = FrameLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                dp(36),
                Gravity.CENTER_HORIZONTAL or Gravity.BOTTOM
            ).apply { bottomMargin = dp(96) }
        }
        rotateControl.addView(ImageView(this).apply {
            setImageResource(R.drawable.ic_vp_rotate)
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            layoutParams = LinearLayout.LayoutParams(dp(20), dp(20))
        })
        rotateControl.addView(TextView(this).apply {
            text = "全屏显示"
            setTextColor(Color.WHITE)
            textSize = 13f
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            ).apply { marginStart = dp(6) }
        }.also { rotateLabel = it })
        root.addView(rotateControl)
        rotateBtn = rotateControl
        stageRoot = root
        // 布局/旋转变化后重新把按钮贴到视频画面底边
        root.addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> updateRotatePlacement() }

        // 底部控制条：时间 + 进度条 + 右下角操作按钮
        val panel = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.BOTTOM
            setBackgroundColor(0x66000000.toInt())
            val pad = dp(12)
            setPadding(pad, dp(10), pad, pad)
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.WRAP_CONTENT,
                Gravity.BOTTOM
            )
        }

        timeText = TextView(this).apply {
            setTextColor(0xFFFFFFFF.toInt())
            textSize = 12f
            text = "00:00 / 00:00"
        }
        panel.addView(timeText)

        seekBar = SeekBar(this).apply {
            max = 100
            progress = 0
            setOnSeekBarChangeListener(object : SeekBar.OnSeekBarChangeListener {
                override fun onProgressChanged(sb: SeekBar?, progress: Int, fromUser: Boolean) {
                    if (fromUser && seeking) updateTimeText(progress)
                }
                override fun onStartTrackingTouch(sb: SeekBar?) { seeking = true }
                override fun onStopTrackingTouch(sb: SeekBar?) {
                    seeking = false
                    val mp = video?.let { runCatching { it.duration }.getOrDefault(0) } ?: 0
                    if (mp > 0) video?.seekTo((sb?.progress ?: 0) * mp / 100)
                }
            })
        }
        panel.addView(seekBar)

        val actionRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.END or Gravity.CENTER_VERTICAL
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT
            )
        }
        val spacer = View(this).apply {
            layoutParams = LinearLayout.LayoutParams(0, 0, 1f)
        }
        val downloadBtn = makeIconButton(R.drawable.ic_vp_download, 40)
        downloadBtn.setOnClickListener { saveToGallery() }
        val shareBtn = makeIconButton(R.drawable.ic_vp_share, 40)
        shareBtn.setOnClickListener { shareVideo() }
        actionRow.addView(spacer)
        actionRow.addView(downloadBtn)
        actionRow.addView(shareBtn)
        controlsActionRow = actionRow
        panel.addView(actionRow)
        root.addView(panel)
        controlsPanel = panel

        // 点按视频任意位置（按钮/进度条之外）：切换播放暂停并呼出控制条
        root.setOnClickListener { togglePlayPause() }

        setContentView(root)
        applyRotatePlacement()

        videoView.setOnPreparedListener { mp ->
            mp.setVideoScalingMode(MediaPlayer.VIDEO_SCALING_MODE_SCALE_TO_FIT)
            if (mp.videoWidth > 0 && mp.videoHeight > 0) {
                videoAspect = mp.videoWidth.toFloat() / mp.videoHeight.toFloat()
            }
            videoView.start()
            syncPlayState()
            showControls()
            updateRotatePlacement()
            uiHandler.post(pollProgress)
        }
        videoView.setOnErrorListener { _, what, extra ->
            Toast.makeText(this, "无法播放该视频（$what/$extra）", Toast.LENGTH_LONG).show()
            finish()
            true
        }
        videoView.setOnCompletionListener {
            videoView.seekTo(0)
            videoView.pause()
            syncPlayState()
            showControls()
        }
    }

    private fun makeIconButton(iconRes: Int, sizeDp: Int): ImageButton {
        return ImageButton(this).apply {
            setImageResource(iconRes)
            background = null
            setBackgroundColor(0x33FFFFFF)
            scaleType = ImageView.ScaleType.CENTER_INSIDE
            val pad = dp(9)
            setPadding(pad, pad, pad, pad)
            val size = dp(sizeDp)
            layoutParams = LinearLayout.LayoutParams(size, size).apply {
                marginStart = dp(6)
            }
            elevation = 0f
            stateListAnimator = null
            contentDescription = null
        }
    }

    private fun togglePlayPause() {
        val v = video ?: return
        if (v.isPlaying) v.pause() else v.start()
        syncPlayState()
        showControls()
    }

    private fun syncPlayState() {
        val playing = video?.isPlaying == true
        centerIndicator?.apply {
            setImageResource(if (playing) R.drawable.ic_vp_pause else R.drawable.ic_vp_play)
            alpha = if (playing) 0.45f else 1f
            visibility = View.VISIBLE
        }
        if (playing) scheduleAutoHide() else uiHandler.removeCallbacks(hideControls)
    }

    private fun showControls() {
        controlsPanel?.visibility = View.VISIBLE
        rotateBtn?.visibility = View.VISIBLE
        updateRotatePlacement()
        if (video?.isPlaying == true) scheduleAutoHide()
    }

    private fun hideControls() {
        controlsPanel?.visibility = View.GONE
        rotateBtn?.visibility = View.GONE
    }

    /**
     * 视频画面在全屏 VideoView 内按 SCALE_TO_FIT 垂直居中；
     * 横竖屏按钮放在实际画面底边之外，按钮顶边正好贴住画面底部。
     */
    private fun updateRotatePlacement() {
        val btn = rotateBtn ?: return
        val root = stageRoot ?: return
        if (rotated || btn.parent !== root) return
        val cw = root.width
        val ch = root.height
        if (cw <= 0 || ch <= 0) return

        val btnSize = dp(36)
        val aspect = if (videoAspect > 0f) videoAspect else cw.toFloat() / ch
        val displayHeight = if (aspect >= cw.toFloat() / ch) {
            (cw / aspect).toInt().coerceAtMost(ch)
        } else {
            ch
        }
        val videoBottom = (ch - displayHeight) / 2 + displayHeight
        // FrameLayout 的 bottomMargin 从容器底部算起：按钮顶边 = ch - margin - 按钮高度。
        // 再减一个 5px 的呼吸间距，按钮不贴死在画面底边上。
        val gap = dp(5)
        val bottom = (ch - videoBottom - btnSize - gap).coerceAtLeast(0)
        val lp = btn.layoutParams as? FrameLayout.LayoutParams ?: return
        if (lp.bottomMargin != bottom) {
            lp.bottomMargin = bottom
            btn.layoutParams = lp
        }
    }

    private fun scheduleAutoHide() {
        uiHandler.removeCallbacks(hideControls)
        uiHandler.postDelayed(hideControls, AUTO_HIDE_MS)
    }

    private fun syncProgress() {
        val v = video ?: return
        val duration = runCatching { v.duration }.getOrDefault(0)
        if (duration <= 0 || seeking) return
        val position = runCatching { v.currentPosition }.getOrDefault(0)
        val progress = (position * 100 / duration).coerceIn(0, 100)
        seekBar?.progress = progress
        updateTimeText(progress)
    }

    private fun updateTimeText(progress: Int) {
        val duration = runCatching { video?.duration ?: 0 }.getOrDefault(0)
        val position = duration * progress / 100
        timeText?.text = "${formatTime(position)} / ${formatTime(duration)}"
    }

    private fun formatTime(ms: Int): String {
        val totalSec = ms / 1000
        val mm = totalSec / 60
        val ss = totalSec % 60
        return "%02d:%02d".format(mm, ss)
    }

    private fun toggleRotate() {
        rotated = !rotated
        requestedOrientation = if (rotated) {
            ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
        } else {
            ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        }
        applyRotatePlacement()
    }

    /** 竖屏时按钮浮在画面下方居中；横屏时并入右下角操作行最右侧。 */
    private fun applyRotatePlacement() {
        val rotate = rotateBtn as? LinearLayout ?: return
        val root = stageRoot as? ViewGroup ?: return
        val row = controlsActionRow ?: return
        (rotate.parent as? ViewGroup)?.removeView(rotate)
        val bg = rotate.background as? GradientDrawable
        if (rotated) {
            // 横屏时并进右下角操作行：只留图标，去掉"全屏显示"文字，收成 36dp 圆钮
            rotateLabel?.visibility = View.GONE
            rotate.gravity = Gravity.CENTER
            rotate.setPadding(dp(8), dp(4), dp(8), dp(4))
            bg?.cornerRadius = dp(18).toFloat()
            rotate.layoutParams = LinearLayout.LayoutParams(dp(36), dp(36)).apply {
                marginStart = dp(6)
            }
            row.addView(rotate)
        } else {
            // 竖屏：恢复"图标 + 全屏显示"的胶囊样式，并回到画面下方居中
            rotateLabel?.visibility = View.VISIBLE
            rotate.gravity = Gravity.CENTER_VERTICAL
            rotate.setPadding(dp(12), dp(6), dp(12), dp(6))
            bg?.cornerRadius = dp(18).toFloat()
            rotate.layoutParams = FrameLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                dp(36),
                Gravity.CENTER_HORIZONTAL or Gravity.BOTTOM
            ).apply { bottomMargin = dp(96) }
            root.addView(rotate)
            updateRotatePlacement()
        }
        rotate.visibility = if (controlsPanel?.visibility == View.VISIBLE) View.VISIBLE else View.GONE
    }

    /** 写入系统视频相册（Movies/JC Shell），读取来源 content URI 流。 */
    private fun saveToGallery() {
        try {
            val resolver = contentResolver
            val values = android.content.ContentValues().apply {
                put(Video.Media.DISPLAY_NAME, sourceName)
                put(Video.Media.MIME_TYPE, "video/mp4")
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    put(Video.Media.RELATIVE_PATH, "${Environment.DIRECTORY_MOVIES}/JC Shell")
                    put(Video.Media.IS_PENDING, 1)
                }
            }
            val uri = resolver.insert(Video.Media.EXTERNAL_CONTENT_URI, values)
                ?: throw IllegalStateException("无法创建视频条目")
            try {
                resolver.openOutputStream(uri)?.use { out ->
                    resolver.openInputStream(sourceUri)?.use { input -> input.copyTo(out) }
                        ?: throw IllegalStateException("无法读取视频")
                } ?: throw IllegalStateException("无法写入视频")
            } catch (e: Exception) {
                resolver.delete(uri, null, null)
                throw e
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val done = android.content.ContentValues().apply {
                    put(Video.Media.IS_PENDING, 0)
                }
                resolver.update(uri, done, null, null)
            }
            Toast.makeText(this, "已保存到相册", Toast.LENGTH_SHORT).show()
        } catch (e: Exception) {
            Toast.makeText(this, "保存失败: ${e.message}", Toast.LENGTH_LONG).show()
        }
    }

    /**
     * 分享用的 URI。
     *
     * 接收到的视频是应用私有目录下的普通文件，播放器拿到的就是 file://。
     * Android 7 起 file:// 一旦离开本进程就会抛 FileUriExposedException
     * （"exposed beyond app through ClipData.Item.getUri()"），所以必须先
     * 经 FileProvider 换成 content:// 再交出去。
     */
    private fun shareableUri(): Uri {
        if (sourceUri.scheme != "file") return sourceUri
        val path = sourceUri.path ?: return sourceUri
        return FileProvider.getUriForFile(this, "$packageName.fileprovider", File(path))
    }

    /** 拉起系统分享面板，把视频 content URI 发给其他应用。 */
    private fun shareVideo() {
        try {
            val shareUri = shareableUri()
            val mime = contentResolver.getType(shareUri) ?: "video/*"
            val send = Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, shareUri)
                putExtra(Intent.EXTRA_SUBJECT, sourceName)
                // Android 4.1+ 的 URI 授权实际看 ClipData，缺这行部分目标应用会拿到不可读的 URI
                clipData = android.content.ClipData.newRawUri(sourceName, shareUri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            val targets = try {
                packageManager.queryIntentActivities(send, android.content.pm.PackageManager.MATCH_DEFAULT_ONLY)
            } catch (_: Exception) { emptyList() }
            for (info in targets) {
                grantUriPermission(
                    info.activityInfo.packageName, shareUri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            }
            val chooser = Intent.createChooser(send, sourceName).apply {
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(chooser)
        } catch (e: Exception) {
            Toast.makeText(this, "分享失败: ${e.message}", Toast.LENGTH_LONG).show()
        }
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    override fun onBackPressed() {
        finish()
    }

    /** 统一收口：退出前释放解码器并还原方向，避免主 Activity 的 WebView 回来后黑屏。 */
    override fun finish() {
        requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        video?.stopPlayback()
        super.finish()
    }

    override fun onPause() {
        video?.pause()
        super.onPause()
    }

    override fun onResume() {
        super.onResume()
        video?.let { player ->
            if (player.currentPosition < player.duration) player.start()
        }
    }

    override fun onDestroy() {
        uiHandler.removeCallbacks(hideControls)
        uiHandler.removeCallbacks(pollProgress)
        video?.stopPlayback()
        video = null
        super.onDestroy()
    }
}
