package app.tauri.lankeepalive

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.view.View
import kotlin.math.min

class JcLaunchView(context: Context) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val logo: Bitmap? = runCatching {
        BitmapFactory.decodeResource(resources, context.applicationInfo.icon)
    }.getOrNull()
    private val startedAt = System.nanoTime()
    private val pulse = Runnable { invalidate() }

    init {
        setBackgroundColor(Color.rgb(11, 22, 34))
        post(pulse)
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0f || h <= 0f) return
        val cx = w / 2
        val cy = h * 0.44f
        val radius = min(w * 0.36f, h * 0.16f)
        val elapsed = (System.nanoTime() - startedAt) / 1_000_000_000.0

        paint.style = Paint.Style.FILL
        paint.shader = android.graphics.RadialGradient(
            cx, cy, radius * 1.8f, intArrayOf(0x4435D99A, 0x1A22D3B8, Color.TRANSPARENT),
            floatArrayOf(0f, 0.48f, 1f), android.graphics.Shader.TileMode.CLAMP
        )
        canvas.drawCircle(cx, cy, radius * 1.8f, paint)
        paint.shader = null

        paint.style = Paint.Style.STROKE
        paint.strokeWidth = dp(1f)
        paint.color = 0x3035D99A
        canvas.drawCircle(cx, cy, radius, paint)
        canvas.drawCircle(cx, cy, radius * 1.29f, paint)

        paint.color = 0xCC35D99A.toInt()
        canvas.drawArc(
            RectF(cx - radius, cy - radius, cx + radius, cy + radius),
            ((elapsed * 105.0) % 360.0).toFloat(), 78f, false, paint
        )
        paint.color = 0xAA22D3B8.toInt()
        canvas.drawArc(
            RectF(cx - radius * 1.29f, cy - radius * 1.29f, cx + radius * 1.29f, cy + radius * 1.29f),
            (-elapsed * 69.0 % 360.0).toFloat(), 48f, false, paint
        )

        val logoSize = radius * 0.66f
        logo?.let {
            val dst = RectF(cx - logoSize / 2, cy - logoSize / 2, cx + logoSize / 2, cy + logoSize / 2)
            paint.style = Paint.Style.FILL
            canvas.drawBitmap(it, null, dst, paint)
        }

        paint.shader = android.graphics.LinearGradient(
            0f, h * 0.65f, 0f, h, 0xFF0E1C2A.toInt(), 0xFF0A141F.toInt(),
            android.graphics.Shader.TileMode.CLAMP
        )
        canvas.drawRect(0f, h * 0.65f, w, h, paint)
        paint.shader = null
        paint.style = Paint.Style.FILL
        paint.textAlign = Paint.Align.CENTER
        paint.color = 0xFFF2F7F5.toInt()
        paint.textSize = dp(26f)
        paint.typeface = android.graphics.Typeface.create("sans-serif", android.graphics.Typeface.BOLD)
        canvas.drawText("JC Shell", cx, cy + radius * 1.72f, paint)
        paint.color = 0x99BEECEA.toInt()
        paint.textSize = dp(12f)
        paint.typeface = android.graphics.Typeface.DEFAULT
        canvas.drawText("终端 · 文件 · 互传", cx, cy + radius * 1.72f + dp(23f), paint)
        paint.color = 0xFF35D99A.toInt()
        val dotY = h - dp(55f)
        val dotShift = ((elapsed * 3).toInt() % 3)
        for (index in 0..2) {
            paint.alpha = if (index == dotShift) 255 else 75
            canvas.drawCircle(cx + dp((index - 1) * 13f), dotY, dp(3f), paint)
        }
        paint.alpha = 255
        postInvalidateOnAnimation()
    }

    private fun dp(value: Float) = value * resources.displayMetrics.density
}
