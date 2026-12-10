package app.tauri.lankeepalive

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Shader
import android.view.View
import android.view.animation.AccelerateDecelerateInterpolator
import kotlin.math.min

/**
 * 原生扫码取景层：四角绿框 + 上下往复的扫描线。
 *
 * 为什么需要它：扫码走的是独立全屏 Activity（QrScannerActivity），CameraX 的 PreviewView
 * 铺满整屏，WebView 那套 .m-qrscan__frame 被完全盖住 —— 相机画面上什么都不剩，
 * 用户看到的就是「一片黑 + 一行提示」，没有扫码的视觉引导。
 *
 * 视觉参数与 WebView 版（src/styles/mobile.css 的 .m-qrscan__corner / __laser）保持一致：
 * 取景区 min(屏宽 70%, 280dp) 居中、角 26dp/线宽 3dp、绿 #4ADE80、
 * 扫描线左右各留 8%、2dp 高、2.4s 一个来回（单程 1.2s + REVERSE）。
 */
class QrScanOverlay(context: Context) : View(context) {
    private val density = resources.displayMetrics.density
    private fun dp(value: Float) = value * density

    private val green = Color.parseColor("#4ADE80")
    private val cornerLen = dp(26f)
    private val lineHeight = dp(2f)
    private val frameRect = RectF()

    private val cornerPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = green
        style = Paint.Style.STROKE
        strokeWidth = dp(3f)
        strokeCap = Paint.Cap.ROUND
        strokeJoin = Paint.Join.ROUND
    }

    private val laserPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
        // 光晕需要软件层，否则 setShadowLayer 在硬件加速下不生效
        setShadowLayer(dp(6f), 0f, 0f, green)
    }

    private val cornerPath = Path()

    /** 扫描线纵向进度：0.10 → 0.88 往复（与 CSS keyframes 的 10% / 88% 对齐） */
    private var progress = 0.10f

    private val animator: ValueAnimator = ValueAnimator.ofFloat(0.10f, 0.88f).apply {
        duration = 1200L
        // REVERSE 才是「上下往复扫描」；RESTART 会让光线瞬间跳回顶部
        repeatMode = ValueAnimator.REVERSE
        repeatCount = ValueAnimator.INFINITE
        interpolator = AccelerateDecelerateInterpolator()
        addUpdateListener {
            progress = it.animatedValue as Float
            invalidate()
        }
    }

    init {
        setLayerType(LAYER_TYPE_SOFTWARE, null)
        isClickable = false
        isFocusable = false
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        val size = min(w * 0.7f, dp(280f))
        val left = (w - size) / 2f
        val top = (h - size) / 2f
        frameRect.set(left, top, left + size, top + size)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        if (frameRect.isEmpty) return
        val l = frameRect.left
        val t = frameRect.top
        val r = frameRect.right
        val b = frameRect.bottom

        // 四个 L 形角，round join 模拟 CSS 的 8px 圆角
        cornerPath.reset()
        cornerPath.moveTo(l, t + cornerLen)
        cornerPath.lineTo(l, t)
        cornerPath.lineTo(l + cornerLen, t)

        cornerPath.moveTo(r - cornerLen, t)
        cornerPath.lineTo(r, t)
        cornerPath.lineTo(r, t + cornerLen)

        cornerPath.moveTo(r, b - cornerLen)
        cornerPath.lineTo(r, b)
        cornerPath.lineTo(r - cornerLen, b)

        cornerPath.moveTo(l + cornerLen, b)
        cornerPath.lineTo(l, b)
        cornerPath.lineTo(l, b - cornerLen)
        canvas.drawPath(cornerPath, cornerPaint)

        // 扫描线：左右各留 8%，两端透明、中间实绿，随进度做明暗呼吸
        val y = t + frameRect.height() * progress
        val inset = frameRect.width() * 0.08f
        val x1 = l + inset
        val x2 = r - inset
        laserPaint.shader = LinearGradient(
            x1, 0f, x2, 0f,
            intArrayOf(Color.TRANSPARENT, green, Color.TRANSPARENT),
            floatArrayOf(0f, 0.5f, 1f),
            Shader.TileMode.CLAMP
        )
        // 顶部最淡、底部最亮，和 WebView 版 opacity .3 → 1 的节奏一致
        laserPaint.alpha = (0.30f + 0.70f * progress).coerceIn(0f, 1f).let { (it * 255).toInt() }
        canvas.drawRect(x1, y - lineHeight / 2f, x2, y + lineHeight / 2f, laserPaint)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (!animator.isStarted) animator.start()
    }

    override fun onDetachedFromWindow() {
        animator.cancel()
        super.onDetachedFromWindow()
    }
}