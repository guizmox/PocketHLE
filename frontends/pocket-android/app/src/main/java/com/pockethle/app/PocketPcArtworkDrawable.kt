package com.pockethle.app

import android.graphics.*
import android.graphics.drawable.Drawable

/** Shared Pocket PC tile: keep the icon's aspect ratio inside the device screen. */
class PocketPcArtworkDrawable(private val icon: Bitmap?, private val target: String?) : Drawable() {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)
    override fun draw(canvas: Canvas) {
        val save = canvas.save()
        val scale = minOf(bounds.width() / 126f, bounds.height() / 126f)
        canvas.translate(bounds.exactCenterX() - 63f * scale, bounds.exactCenterY() - 63f * scale)
        canvas.scale(scale, scale)
        paint.color = Color.rgb(98,112,130)
        paint.style = Paint.Style.FILL
        canvas.drawRoundRect(22f,5f,104f,121f,10f,10f,paint)
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = 1.5f
        paint.color = Color.rgb(158,174,193)
        canvas.drawRoundRect(22f,5f,104f,121f,10f,10f,paint)
        paint.style = Paint.Style.FILL
        paint.color = Color.rgb(38,61,80)
        canvas.drawRoundRect(30f,16f,96f,97f,3f,3f,paint)
        if (icon != null) {
            val area = if (target == null) RectF(35f, 21f, 91f, 92f) else RectF(37f, 21.5f, 89f, 73.5f)
            val factor = minOf(area.width() / icon.width, area.height() / icon.height)
            val w = icon.width * factor
            val h = icon.height * factor
            area.inset((area.width() - w) / 2, (area.height() - h) / 2)
            canvas.drawBitmap(icon, null, area, paint)
        }
        if (target != null || icon == null) {
            paint.color = Color.rgb(220, 234, 246)
            paint.textSize = 11f
            paint.textAlign = Paint.Align.CENTER
            if (target == null) {
                canvas.drawText("PocketPC/", 63f, 54f, paint)
                canvas.drawText("WinMobile", 63f, 67f, paint)
            } else {
                val width = paint.measureText(target)
                if (width > 62f) paint.textSize *= 62f / width
                val center = if (icon == null) 56.5f else 86f
                canvas.drawText(target, 63f, center - (paint.ascent() + paint.descent()) / 2, paint)
            }
        }
        paint.color = Color.rgb(204,214,225)
        canvas.drawCircle(63f,109f,5f,paint)
        canvas.restoreToCount(save)
    }
    override fun setAlpha(alpha: Int) { paint.alpha = alpha; invalidateSelf() }
    override fun setColorFilter(colorFilter: ColorFilter?) { paint.colorFilter = colorFilter; invalidateSelf() }
    @Deprecated("Drawable opacity")
    override fun getOpacity(): Int = PixelFormat.TRANSLUCENT
}
