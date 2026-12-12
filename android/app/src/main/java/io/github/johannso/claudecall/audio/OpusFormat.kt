package io.github.johannso.claudecall.audio

import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Pure helpers around the Opus bitstream (RFC 6716 / RFC 7845), independent of MediaCodec. */
object OpusFormat {
    const val SAMPLE_RATE = 48000
    const val FRAME_SAMPLES = 960 // 20 ms at 48 kHz

    /** OpusHead identification header (RFC 7845 §5.1), which MediaCodec's decoder wants as csd-0. */
    fun opusHead(channels: Int = 1, preSkip: Int = 0, inputRate: Int = SAMPLE_RATE): ByteArray {
        val b = ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN)
        b.put("OpusHead".toByteArray(Charsets.US_ASCII))
        b.put(1) // version
        b.put(channels.toByte())
        b.putShort(preSkip.toShort())
        b.putInt(inputRate)
        b.putShort(0) // output gain
        b.put(0) // channel mapping family 0: mono/stereo
        return b.array()
    }

    /** csd-1 / csd-2 for MediaCodec: a 64-bit little-endian duration in nanoseconds. */
    fun nanosLE(ns: Long): ByteArray = ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(ns).array()

    /** Duration of one frame in the packet, in microseconds, from the TOC byte (RFC 6716 §3.1). */
    fun frameDurationUs(toc: Int): Int {
        val config = (toc and 0xff) shr 3
        return when {
            config < 12 -> intArrayOf(10_000, 20_000, 40_000, 60_000)[config % 4] // SILK
            config < 16 -> intArrayOf(10_000, 20_000)[config % 2] // hybrid
            else -> intArrayOf(2_500, 5_000, 10_000, 20_000)[config % 4] // CELT
        }
    }

    /** Number of frames in a packet, or -1 if the packet is malformed. */
    fun frameCount(packet: ByteArray): Int {
        if (packet.isEmpty()) return -1
        return when (packet[0].toInt() and 0x3) {
            0 -> 1
            1, 2 -> 2
            else -> if (packet.size < 2) -1 else (packet[1].toInt() and 0x3f).takeIf { it > 0 } ?: -1
        }
    }

    /** Total audio in a packet, in microseconds, or -1 if malformed. */
    fun packetDurationUs(packet: ByteArray): Int {
        val n = frameCount(packet)
        return if (n < 0) -1 else n * frameDurationUs(packet[0].toInt())
    }

    fun isStereo(packet: ByteArray): Boolean = packet.isNotEmpty() && (packet[0].toInt() and 0x4) != 0
}

/** Little-endian 16-bit PCM <-> ShortArray. */
object Pcm {
    fun toBytes(pcm: ShortArray, length: Int = pcm.size): ByteArray {
        val b = ByteBuffer.allocate(length * 2).order(ByteOrder.LITTLE_ENDIAN)
        b.asShortBuffer().put(pcm, 0, length)
        return b.array()
    }

    fun fromBytes(bytes: ByteArray): ShortArray {
        val out = ShortArray(bytes.size / 2)
        ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer().get(out)
        return out
    }

    /** Root mean square of the samples, 0..1. */
    fun rms(pcm: ShortArray, from: Int = 0, to: Int = pcm.size): Double {
        if (to <= from) return 0.0
        var sum = 0.0
        for (i in from until to) {
            val v = pcm[i] / 32768.0
            sum += v * v
        }
        return kotlin.math.sqrt(sum / (to - from))
    }
}
