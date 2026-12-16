package io.github.johannso.claudecall.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Typeface
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import io.github.johannso.claudecall.R
import io.github.johannso.claudecall.net.Agent

/** What fills the round tile: a logo, or the first letter of a harness we have no logo for. */
private class MarkStyle(val background: Color, val icon: Int?, val letter: String)

private fun markStyle(agent: Agent): MarkStyle {
    if (agent.id == Agent.TEST) return MarkStyle(Color(0xFFC96442), R.drawable.ic_stat_call, "")
    val logo = agentLogo(agent.id) ?: return MarkStyle(Color(0xFF4A4541), null, agent.initial)
    // The official marks are made for light ground and most are plain black; these two are bright green.
    val onDark = agent.id == "trae" || agent.id == "junie"
    return MarkStyle(if (onDark) Color(0xFF101216) else Color.White, logo, "")
}

private const val LOGO_SHARE = 0.58f
private const val LETTER_SHARE = 0.45f

/** The official logo of the calling harness on a round tile. The name always stands next to it. */
@Composable
fun AgentMark(agent: Agent, size: Dp, modifier: Modifier = Modifier) {
    val style = markStyle(agent)
    Box(
        // The hairline keeps the white tile visible on light ground.
        modifier.size(size).clip(CircleShape).background(style.background).border(1.dp, Color(0x14000000), CircleShape),
        contentAlignment = Alignment.Center,
    ) {
        if (style.icon != null) {
            Image(painterResource(style.icon), contentDescription = null, modifier = Modifier.size(size * LOGO_SHARE))
        } else {
            val letterSize = with(LocalDensity.current) { (size * LETTER_SHARE).toSp() }
            Text(style.letter, color = Color.White, fontSize = letterSize, fontWeight = FontWeight.SemiBold)
        }
    }
}

/** The same mark as a bitmap, for notifications. */
fun agentBitmap(context: Context, agent: Agent, sizePx: Int): Bitmap {
    val style = markStyle(agent)
    val bitmap = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
    val canvas = Canvas(bitmap)
    val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = style.background.toArgb() }
    val c = sizePx / 2f
    canvas.drawCircle(c, c, c, paint)
    if (style.icon != null) {
        val half = sizePx * LOGO_SHARE / 2
        ContextCompat.getDrawable(context, style.icon)?.mutate()?.apply {
            setBounds((c - half).toInt(), (c - half).toInt(), (c + half).toInt(), (c + half).toInt())
            draw(canvas)
        }
    } else {
        paint.color = android.graphics.Color.WHITE
        paint.textSize = sizePx * LETTER_SHARE
        paint.textAlign = Paint.Align.CENTER
        paint.typeface = Typeface.DEFAULT_BOLD
        canvas.drawText(style.letter, c, c - (paint.ascent() + paint.descent()) / 2, paint)
    }
    return bitmap
}
