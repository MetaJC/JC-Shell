package app.tauri.lankeepalive

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.view.View
import kotlin.math.min

/**
 * 冷启动开屏动画（原生自绘，盖在整个 window 上）。
 *
 * 背景必须是一块纯色 #0B1622：
 * 之前底部画了一条 LinearGradient 的矩形（0.65h → h），和上半部分的底色对不上，
 * 于是屏幕上出现一条明显的分界线，且渐变在 8bit 下还会分层成「一条一条」，
 * 所以这里彻底去掉渐变，整屏只剩一块底色 + 圆心的径向光晕。
 */
class JcLaunchView(context: Context) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    // 中心 LOGO：优先用专门切好的品牌图（res/drawable-nodpi/jc_launch_logo.png）。
    // 不能用 applicationInfo.icon —— 那是 adaptive icon（XML），BitmapFactory 解不出来，
    // 会静默返回 null，环心就一直是空的（之前几版「看不见 LOGO」的真正原因）。
    private val logo: Bitmap? = runCatching {
        val id = resources.getIdentifier("jc_launch_logo", "drawable", context.packageName)
        if (id != 0) BitmapFactory.decodeResource(resources, id) else null
    }.getOrNull() ?: runCatching {
        BitmapFactory.decodeResource(resources, context.applicationInfo.icon)
    }.getOrNull()
    /**
     * 入场计时只在窗口真正获得焦点时启动。
     *
     * 系统 SplashScreen 挡住窗口期间，本 View 也可能提前 onDraw；若从那次 onDraw 开始计时，
     * 被遮挡期间的时间会被一次性“追帧”，用户看到的是熊猫/圆环突然跳一下，而不是动画。
     * startedAt=0 时只画与系统启动图完全重合的静态熊猫，不画环和文字。
     */
    private var startedAt = 0L
    private val pulse = Runnable { invalidate() }

    init {
        setBackgroundColor(Color.rgb(11, 22, 34))
        post(pulse)
    }

    /** 窗口首次获得焦点：从用户真正可见的时刻开始播放，不追帧、不重播、不跳位置。 */
    fun startEntry() {
        if (startedAt != 0L) return
        startedAt = System.nanoTime()
        invalidate()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0f || h <= 0f) return
        val cx = w / 2
        // 未获焦点时保持静态首帧；获焦点后才推进时间，绝不把被遮挡的时间追成一帧跳变
        val elapsed = if (startedAt == 0L) 0.0 else (System.nanoTime() - startedAt) / 1_000_000_000.0

        // 文字比圆环晚一点点出现，形成层次
        val textT = (((elapsed * 1000.0) - 120.0) / 320.0).coerceIn(0.0, 1.0)
        val textEase = (1.0 - (1.0 - textT) * (1.0 - textT)).toFloat()

        // 熊猫、圆心、圆环全程固定在同一个位置，不再做整体上移。
        // 系统静图按真机录屏配准到这里的 200dp 熊猫，因此交接时大小和位置都不变。
        val cy = h * 0.5f
        val radius = min(w * 0.36f, h * 0.16f)
        // 环与光晕在窗口获焦后 450ms 淡入：只增加周边元素，不改变熊猫本身。
        val ringT = ((elapsed * 1000.0) / 450.0).coerceIn(0.0, 1.0)
        val ringEase = (1.0 - (1.0 - ringT) * (1.0 - ringT)).toFloat()
        // 圆弧从可见时刻匀速自转，避免进程时钟在交接时带来相位跳变
        val spin = elapsed * 120.0
        // 光晕极缓的呼吸（±6%，3.6s 一个来回）
        val breathe = 0.94 + 0.06 * Math.sin(elapsed * 2.0 * Math.PI / 3.6)

        paint.alpha = (255 * ringEase * breathe).toInt().coerceIn(0, 255)
        paint.style = Paint.Style.FILL
        paint.shader = RadialGradient(
            cx, cy, radius * 1.8f, intArrayOf(0x4435D99A, 0x1A22D3B8, Color.TRANSPARENT),
            floatArrayOf(0f, 0.48f, 1f), Shader.TileMode.CLAMP
        )
        canvas.drawCircle(cx, cy, radius * 1.8f, paint)
        paint.shader = null

        paint.style = Paint.Style.STROKE
        paint.strokeWidth = dp(1f)
        paint.color = Color.argb((0x30 * ringEase).toInt(), 0x35, 0xD9, 0x9A)
        canvas.drawCircle(cx, cy, radius, paint)
        canvas.drawCircle(cx, cy, radius * 1.29f, paint)

        paint.color = Color.argb((0xCC * ringEase).toInt(), 0x35, 0xD9, 0x9A)
        canvas.drawArc(
            RectF(cx - radius, cy - radius, cx + radius, cy + radius),
            (spin % 360.0).toFloat(), 78f, false, paint
        )
        paint.color = Color.argb((0xAA * ringEase).toInt(), 0x22, 0xD3, 0xB8)
        canvas.drawArc(
            RectF(cx - radius * 1.29f, cy - radius * 1.29f, cx + radius * 1.29f, cy + radius * 1.29f),
            (-spin % 360.0).toFloat(), 48f, false, paint
        )

        logo?.let {
            // 固定 200dp 宽（与窗口背景/系统启动图同一物理尺寸），按自身宽高比取高
            val ratio = if (it.height > 0) it.width.toFloat() / it.height.toFloat() else 1f
            val dstW = dp(200f)
            val dstH = dstW / ratio
            val dst = RectF(cx - dstW / 2, cy - dstH / 2, cx + dstW / 2, cy + dstH / 2)
            paint.style = Paint.Style.FILL
            paint.isFilterBitmap = true
            paint.alpha = 255
            canvas.drawBitmap(it, null, dst, paint)
            paint.isFilterBitmap = false
        }

        paint.style = Paint.Style.FILL
        paint.textAlign = Paint.Align.CENTER
        paint.color = Color.argb((255 * textEase).toInt(), 0xF2, 0xF7, 0xF5)
        paint.textSize = dp(26f)
        paint.typeface = Typeface.create("sans-serif", Typeface.BOLD)
        canvas.drawText("JC Shell", cx, cy + radius * 1.72f, paint)
        paint.color = Color.argb((0x99 * textEase).toInt(), 0xBE, 0xEC, 0xEA)
        paint.textSize = dp(12f)
        paint.typeface = Typeface.DEFAULT
        canvas.drawText("终端 · 文件 · 互传", cx, cy + radius * 1.72f + dp(23f), paint)
        paint.color = Color.argb((255 * textEase).toInt(), 0x35, 0xD9, 0x9A)
        val dotY = h - dp(55f)
        val dotShift = ((elapsed * 3).toInt() % 3)
        for (index in 0..2) {
            paint.alpha = (((if (index == dotShift) 255 else 75) * textEase).toInt())
            canvas.drawCircle(cx + dp((index - 1) * 13f), dotY, dp(3f), paint)
        }
        paint.alpha = 255
        if (startedAt != 0L) postInvalidateOnAnimation()
    }

    private fun dp(value: Float) = value * resources.displayMetrics.density
}