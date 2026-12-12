package io.github.johannso.claudecall.audio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

class ThinkingToneAndReconnectTest {
    @Test
    fun toneIsQuietAndMostlySilent() {
        val tone = ThinkingTone(48000)
        val period = ShortArray(48000 * 1800 / 1000)
        tone.fill(period)
        val peak = period.maxOf { abs(it.toInt()) }
        assertTrue("audible", peak > 500)
        assertTrue("but soft (≤ 5 % full scale)", peak <= (0.05 * 32767).toInt() + 1)
        val loud = period.count { abs(it.toInt()) > 50 }
        assertTrue("blips, not a drone", loud < period.size / 5)
        // Starts and ends silent: no clicks at the frame edges.
        assertEquals(0, period.first().toInt())
        assertTrue(abs(period[48000 * 69 / 1000].toInt()) < 400)
    }

    @Test
    fun toneRepeatsAndResets() {
        val a = ThinkingTone(16000)
        val first = ShortArray(320).also { a.fill(it) }
        a.reset()
        val again = ShortArray(320).also { a.fill(it) }
        assertTrue(first.contentEquals(again))
    }

    @Test
    fun reconnectBackoffStaysInsideTheServersGracePeriod() {
        val p = ReconnectPolicy()
        assertEquals(0, p.delayMs(0))
        assertEquals(300, p.delayMs(1))
        assertEquals(1_000, p.delayMs(2))
        assertEquals(2_000, p.delayMs(9))
        assertFalse(p.shouldGiveUp(13_999))
        assertTrue(p.shouldGiveUp(14_000))
        // Enough attempts fit into the 15 s the server waits.
        var t = 0L
        var attempts = 0
        while (!p.shouldGiveUp(t)) {
            t += p.delayMs(attempts++) + 500 // + connect time
        }
        assertTrue(attempts >= 6)
    }
}
