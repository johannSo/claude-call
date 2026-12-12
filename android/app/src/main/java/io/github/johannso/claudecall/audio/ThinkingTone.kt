package io.github.johannso.claudecall.audio

import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin

/**
 * The quiet "Claude is thinking" cue: two soft rising blips every [periodMs]. Played only while the
 * server says "thinking" and nothing else is queued, so you know the line is still alive.
 */
class ThinkingTone(
    private val sampleRate: Int,
    private val periodMs: Int = 1800,
    private val amplitude: Double = 0.05,
) {
    private var pos = 0L

    fun reset() {
        pos = 0
    }

    fun fill(out: ShortArray) {
        val period = sampleRate.toLong() * periodMs / 1000
        val blip = sampleRate * 70 / 1000
        val gap = sampleRate * 50 / 1000
        for (i in out.indices) {
            val t = (pos % period).toInt()
            val v = when {
                t < blip -> tone(t, blip, 587.0)
                t < blip + gap -> 0.0
                t < 2 * blip + gap -> tone(t - blip - gap, blip, 784.0)
                else -> 0.0
            }
            out[i] = (v * 32767).toInt().toShort()
            pos++
        }
    }

    private fun tone(i: Int, len: Int, freq: Double): Double {
        val env = 0.5 - 0.5 * cos(2 * PI * i / len) // raised cosine, no clicks
        return amplitude * env * sin(2 * PI * freq * i / sampleRate)
    }
}
