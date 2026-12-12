package io.github.johannso.claudecall.audio

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin

/** Opus through the device's MediaCodec, checked against packets from the server's libopus. */
@RunWith(AndroidJUnit4::class)
class OpusCodecTest {
    private fun sine(freq: Double, frames: Int, amp: Double = 0.4) = List(frames) { f ->
        ShortArray(960) { i -> (amp * 32767 * sin(2 * PI * freq * (f * 960 + i) / 48000)).toInt().toShort() }
    }

    /** Energy at [freq] relative to the total energy (Goertzel). */
    private fun purity(pcm: ShortArray, freq: Double): Double {
        val k = 2 * cos(2 * PI * freq / 48000)
        var s1 = 0.0
        var s2 = 0.0
        var total = 0.0
        for (x in pcm) {
            val v = x / 32768.0
            val s0 = v + k * s1 - s2
            s2 = s1
            s1 = s0
            total += v * v
        }
        val power = s1 * s1 + s2 * s2 - k * s1 * s2
        return power / (total * pcm.size / 2)
    }

    @Test
    fun opusIsAvailable() {
        assertTrue("this device has no Opus encoder/decoder", OpusSupport.available)
        assertEquals(WireCodec.OPUS, WireCodec.best())
    }

    @Test
    fun decodesPacketsFromServerLibopus() {
        val ctx = InstrumentationRegistry.getInstrumentation().context
        val packets = ctx.assets.open("opus440_libopus.hex").bufferedReader().readLines().filter { it.isNotBlank() }
            .map { hex -> ByteArray(hex.length / 2) { hex.substring(2 * it, 2 * it + 2).toInt(16).toByte() } }
        val dec = OpusDecoder()
        val out = ArrayList<Short>()
        for (p in packets) {
            assertEquals(20_000, OpusFormat.packetDurationUs(p))
            out += dec.decode(p).toList()
        }
        dec.close()
        val pcm = out.toShortArray()
        assertTrue("decoded ${pcm.size} samples", pcm.size >= 20 * 960)
        val tail = pcm.copyOfRange(pcm.size / 4, pcm.size) // skip codec warm-up
        val rms = Pcm.rms(tail)
        assertTrue("rms $rms should be close to 0.28", rms in 0.2..0.36)
        assertTrue("440 Hz must dominate (${purity(tail, 440.0)})", purity(tail, 440.0) > 0.8)
    }

    @Test
    fun roundTripThroughMediaCodec() {
        val enc = OpusEncoder()
        val dec = OpusDecoder()
        val packets = ArrayList<ByteArray>()
        for (f in sine(660.0, 50)) packets += enc.encode(f)
        // Flush: a few frames of silence push out what the encoder still holds.
        repeat(3) { packets += enc.encode(ShortArray(960)) }
        enc.close()
        assertTrue("got ${packets.size} packets for 53 frames", packets.size >= 48)
        for (p in packets) {
            assertEquals("every packet is one 20 ms frame", 20_000, OpusFormat.packetDurationUs(p))
            assertTrue("mono", !OpusFormat.isStereo(p))
            assertTrue("reasonable size ${p.size}", p.size in 3..400)
        }
        val out = ArrayList<Short>()
        for (p in packets) out += dec.decode(p).toList()
        dec.close()
        val pcm = out.toShortArray()
        assertTrue("decoded ${pcm.size} samples", pcm.size >= 45 * 960)
        val mid = pcm.copyOfRange(10 * 960, 40 * 960)
        val rms = Pcm.rms(mid)
        assertTrue("rms $rms", rms in 0.2..0.36)
        assertTrue("660 Hz must survive (${purity(mid, 660.0)})", purity(mid, 660.0) > 0.8)
    }

    @Test
    fun silenceStaysSilent() {
        val enc = OpusEncoder()
        val dec = OpusDecoder()
        val out = ArrayList<Short>()
        repeat(20) { enc.encode(ShortArray(960)).forEach { p -> out += dec.decode(p).toList() } }
        enc.close()
        dec.close()
        val peak = out.maxOfOrNull { abs(it.toInt()) } ?: 0
        assertTrue("peak $peak", peak < 200)
    }
}
