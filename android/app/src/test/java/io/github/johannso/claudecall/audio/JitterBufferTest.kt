package io.github.johannso.claudecall.audio

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class JitterBufferTest {
    private val n = 4 // tiny frames keep the arithmetic readable

    private fun frame(v: Int) = ShortArray(n) { v.toShort() }
    private fun out() = ShortArray(n)

    @Test
    fun waitsForPrefillThenPlaysInOrder() {
        val jb = JitterBuffer(n, prefillFrames = 3)
        val o = out()
        jb.push(frame(1))
        jb.push(frame(2))
        assertFalse("must not start below 60 ms", jb.poll(o))
        jb.push(frame(3))
        assertTrue(jb.poll(o)); assertArrayEquals(frame(1), o)
        assertTrue(jb.poll(o)); assertArrayEquals(frame(2), o)
        assertTrue(jb.poll(o)); assertArrayEquals(frame(3), o)
        assertFalse(jb.poll(o))
        assertEquals(1, jb.underruns)
    }

    @Test
    fun shortTailStillPlaysAfterWaitingPrefillTime() {
        // The end of an utterance can be shorter than the prefill; it must not get stuck.
        val jb = JitterBuffer(n, prefillFrames = 3)
        val o = out()
        jb.push(frame(7))
        assertFalse(jb.poll(o))
        assertFalse(jb.poll(o))
        assertFalse(jb.poll(o))
        assertTrue(jb.poll(o))
        assertArrayEquals(frame(7), o)
    }

    @Test
    fun rebuffersAfterUnderrun() {
        val jb = JitterBuffer(n, prefillFrames = 2)
        val o = out()
        jb.push(frame(1)); jb.push(frame(2))
        assertTrue(jb.poll(o)); assertTrue(jb.poll(o))
        assertFalse(jb.poll(o)) // dry
        jb.push(frame(3))
        assertFalse("back to buffering", jb.poll(o))
        jb.push(frame(4))
        assertTrue(jb.poll(o)); assertArrayEquals(frame(3), o)
    }

    @Test
    fun clearDropsEverything() {
        val jb = JitterBuffer(n, prefillFrames = 1)
        repeat(5) { jb.push(frame(it)) }
        val o = out()
        assertTrue(jb.poll(o))
        jb.clear()
        assertEquals(0, jb.level)
        assertFalse(jb.isPlaying)
        assertFalse(jb.poll(o))
        jb.push(frame(9))
        assertTrue(jb.poll(o)); assertArrayEquals(frame(9), o)
    }

    @Test
    fun overflowDropsOldestAndKeepsLatencyBounded() {
        val jb = JitterBuffer(n, prefillFrames = 1, maxFrames = 3)
        repeat(5) { jb.push(frame(it)) }
        assertEquals(3 * n, jb.level)
        assertEquals(2 * n, jb.dropped)
        val o = out()
        assertTrue(jb.poll(o)); assertArrayEquals(frame(2), o)
        assertTrue(jb.poll(o)); assertArrayEquals(frame(3), o)
        assertTrue(jb.poll(o)); assertArrayEquals(frame(4), o)
    }

    @Test
    fun chunksNotAlignedToFrames() {
        // The Opus decoder may hand out odd sizes; the buffer re-frames them.
        val jb = JitterBuffer(n, prefillFrames = 1)
        jb.push(shortArrayOf(1, 2, 3))
        jb.push(shortArrayOf(4, 5, 6, 7, 8, 9))
        val o = out()
        assertTrue(jb.poll(o)); assertArrayEquals(shortArrayOf(1, 2, 3, 4), o)
        assertTrue(jb.poll(o)); assertArrayEquals(shortArrayOf(5, 6, 7, 8), o)
        assertTrue(jb.poll(o)); assertArrayEquals(shortArrayOf(9, 0, 0, 0), o)
    }

    @Test
    fun wrapsAroundTheRing() {
        val jb = JitterBuffer(n, prefillFrames = 1, maxFrames = 2)
        val o = out()
        for (i in 0 until 50) {
            jb.push(frame(i))
            assertTrue(jb.poll(o))
            assertArrayEquals(frame(i), o)
        }
        assertEquals(0, jb.dropped)
    }

    @Test
    fun realisticServerPacing() {
        // 48 kHz, 20 ms frames, 60 ms prefill; the server sends 6 frames ahead and then one per 20 ms.
        val jb = JitterBuffer(960)
        val o = ShortArray(960)
        repeat(6) { jb.push(ShortArray(960) { 1 }) }
        var played = 0
        repeat(100) {
            jb.push(ShortArray(960) { 1 })
            if (jb.poll(o)) played++
        }
        assertEquals(100, played)
        assertEquals(0, jb.underruns)
        assertEquals(6 * 960, jb.level)
    }

    @Test
    fun concurrentPushAndPoll() {
        val jb = JitterBuffer(960, maxFrames = 400)
        val total = 300
        val producer = Thread { repeat(total) { i -> jb.push(ShortArray(960) { i.toShort() }) } }
        producer.start()
        val o = ShortArray(960)
        var got = 0
        var last = -1
        val deadline = System.currentTimeMillis() + 5_000
        while (got < total && System.currentTimeMillis() < deadline) {
            if (jb.poll(o)) {
                assertTrue("frames must stay whole and ordered", o.all { it == o[0] } && o[0] > last)
                last = o[0].toInt()
                got++
            }
        }
        producer.join()
        assertEquals(total, got)
    }
}
