package io.github.johannso.claudecall.audio

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class OpusFormatTest {
    @Test
    fun opusHeadLayout() {
        val h = OpusFormat.opusHead(channels = 1, preSkip = 312, inputRate = 48000)
        assertEquals(19, h.size)
        assertEquals("OpusHead", String(h, 0, 8, Charsets.US_ASCII))
        assertEquals(1, h[8].toInt()) // version
        assertEquals(1, h[9].toInt()) // channels
        assertEquals(312, (h[10].toInt() and 0xff) or ((h[11].toInt() and 0xff) shl 8))
        assertArrayEquals(byteArrayOf(0x80.toByte(), 0xBB.toByte(), 0, 0), h.copyOfRange(12, 16)) // 48000 LE
        assertArrayEquals(byteArrayOf(0, 0, 0), h.copyOfRange(16, 19)) // gain 0, family 0
    }

    @Test
    fun nanosAreLittleEndian() {
        assertArrayEquals(byteArrayOf(0, 0xB4.toByte(), 0xC4.toByte(), 4, 0, 0, 0, 0), OpusFormat.nanosLE(80_000_000))
    }

    @Test
    fun tocDurations() {
        // config 1 (SILK NB 20 ms), 13 (hybrid SWB 20 ms), 31 (CELT FB 20 ms), 16 (CELT NB 2.5 ms)
        assertEquals(20_000, OpusFormat.frameDurationUs(1 shl 3))
        assertEquals(20_000, OpusFormat.frameDurationUs(13 shl 3))
        assertEquals(20_000, OpusFormat.frameDurationUs(31 shl 3))
        assertEquals(2_500, OpusFormat.frameDurationUs(16 shl 3))
        assertEquals(60_000, OpusFormat.frameDurationUs(3 shl 3))
    }

    @Test
    fun packetDurations() {
        val celt20 = (31 shl 3)
        assertEquals(20_000, OpusFormat.packetDurationUs(byteArrayOf(celt20.toByte(), 1, 2)))
        assertEquals(40_000, OpusFormat.packetDurationUs(byteArrayOf((celt20 or 1).toByte(), 1, 2)))
        assertEquals(60_000, OpusFormat.packetDurationUs(byteArrayOf((celt20 or 3).toByte(), 3, 0)))
        assertEquals(-1, OpusFormat.packetDurationUs(byteArrayOf()))
        assertEquals(-1, OpusFormat.packetDurationUs(byteArrayOf((celt20 or 3).toByte())))
    }

    @Test
    fun packetFromLibopus() {
        // First packet the server's libopus encoder (48 kHz mono, 20 ms) produced for a 440 Hz tone.
        val p = byteArrayOf(0x78.toByte(), 0x82.toByte(), 0xb5.toByte(), 0x5d.toByte(), 0x6c.toByte(), 0x9e.toByte(), 0x99.toByte(), 0xac.toByte(), 0x00.toByte(), 0x00.toByte(), 0x08.toByte(), 0x89.toByte(), 0x1d.toByte(), 0xd9.toByte(), 0xdc.toByte(), 0xca.toByte(), 0xa7.toByte(), 0xd3.toByte(), 0x9e.toByte(), 0xc6.toByte(), 0x5b.toByte(), 0x48.toByte(), 0xe0.toByte(), 0x52.toByte(), 0xc8.toByte(), 0x30.toByte(), 0x72.toByte(), 0x8f.toByte(), 0x4e.toByte(), 0xdc.toByte(), 0xf4.toByte(), 0x4a.toByte(), 0x7e.toByte(), 0xcf.toByte(), 0x1e.toByte(), 0x3f.toByte(), 0x65.toByte(), 0x22.toByte(), 0x43.toByte(), 0x13.toByte(), 0x98.toByte(), 0x3a.toByte(), 0x36.toByte(), 0xde.toByte(), 0x27.toByte(), 0x5e.toByte(), 0xd8.toByte(), 0xf6.toByte(), 0xf2.toByte(), 0x3d.toByte(), 0xac.toByte(), 0x73.toByte(), 0xde.toByte(), 0x7e.toByte(), 0x18.toByte(), 0xdd.toByte(), 0x58.toByte(), 0x3d.toByte(), 0x10.toByte(), 0x2a.toByte(), 0xb8.toByte(), 0xc9.toByte(), 0x0d.toByte(), 0x3d.toByte(), 0x2f.toByte(), 0x43.toByte(), 0x6a.toByte(), 0x03.toByte(), 0x24.toByte(), 0x65.toByte(), 0x74.toByte(), 0xd5.toByte(), 0xe6.toByte(), 0xef.toByte(), 0xdf.toByte(), 0xbd.toByte(), 0xb8.toByte(), 0x7e.toByte(), 0x1b.toByte(), 0xe3.toByte(), 0x7a.toByte(), 0x06.toByte(), 0x66.toByte(), 0x7b.toByte(), 0xaa.toByte(), 0xbd.toByte(), 0x52.toByte(), 0x14.toByte(), 0x83.toByte(), 0xcb.toByte(), 0x52.toByte(), 0x53.toByte(), 0x7e.toByte(), 0x47.toByte(), 0xc5.toByte(), 0x98.toByte(), 0x9f.toByte(), 0x4b.toByte(), 0xe6.toByte(), 0x04.toByte(), 0xdf.toByte(), 0x07.toByte(), 0x3b.toByte(), 0x5d.toByte(), 0x53.toByte(), 0x20.toByte(), 0x3f.toByte(), 0xeb.toByte(), 0xbf.toByte(), 0x54.toByte(), 0x67.toByte(), 0xf3.toByte(), 0xd2.toByte(), 0xde.toByte(), 0x27.toByte(), 0x28.toByte(), 0x41.toByte(), 0x4a.toByte())
        assertEquals(20_000, OpusFormat.packetDurationUs(p))
        assertFalse(OpusFormat.isStereo(p))
        assertTrue(OpusFormat.isStereo(byteArrayOf(0x7c)))
    }

    @Test
    fun pcmRoundTrip() {
        val pcm = shortArrayOf(0, 1, -1, Short.MAX_VALUE, Short.MIN_VALUE, 12345)
        val bytes = Pcm.toBytes(pcm)
        assertEquals(12, bytes.size)
        assertEquals(1, bytes[2].toInt()) // little endian
        assertArrayEquals(pcm, Pcm.fromBytes(bytes))
    }

    @Test
    fun rms() {
        assertEquals(0.0, Pcm.rms(ShortArray(10)), 1e-9)
        assertEquals(0.5, Pcm.rms(ShortArray(10) { 16384 }), 1e-3)
    }

    @Test
    fun wireCodecFrames() {
        assertEquals(960, WireCodec.OPUS.frameSamples)
        assertEquals(320, WireCodec.PCM16.frameSamples)
    }
}
