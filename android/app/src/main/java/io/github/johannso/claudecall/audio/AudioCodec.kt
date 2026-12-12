package io.github.johannso.claudecall.audio

import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.util.Log
import java.nio.ByteOrder

/** Codec negotiated with the server in the WebSocket hello. */
enum class WireCodec(val wireName: String, val sampleRate: Int) {
    /** Opus, 48 kHz mono, 20 ms frames. */
    OPUS("opus", 48000),

    /** Raw 16 kHz s16le, 20 ms frames: fallback for devices without an Opus encoder. */
    PCM16("pcm16", 16000);

    val frameSamples: Int get() = sampleRate / 50

    companion object {
        fun best(): WireCodec = if (OpusSupport.available) OPUS else PCM16
    }
}

interface FrameEncoder : AutoCloseable {
    /** Encodes one 20 ms frame; returns zero or more packets ready to send. */
    fun encode(pcm: ShortArray): List<ByteArray>
}

interface FrameDecoder : AutoCloseable {
    /** Decodes one packet; returns the PCM that became available (may be empty). */
    fun decode(packet: ByteArray): ShortArray
}

fun newEncoder(codec: WireCodec): FrameEncoder = when (codec) {
    WireCodec.OPUS -> OpusEncoder()
    WireCodec.PCM16 -> object : FrameEncoder {
        override fun encode(pcm: ShortArray) = listOf(Pcm.toBytes(pcm))
        override fun close() {}
    }
}

fun newDecoder(codec: WireCodec): FrameDecoder = when (codec) {
    WireCodec.OPUS -> OpusDecoder()
    WireCodec.PCM16 -> object : FrameDecoder {
        override fun decode(packet: ByteArray) = Pcm.fromBytes(packet)
        override fun close() {}
    }
}

object OpusSupport {
    val available: Boolean by lazy {
        runCatching {
            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            val types = { enc: Boolean ->
                list.filter { it.isEncoder == enc }.flatMap { it.supportedTypes.toList() }
            }
            MediaFormat.MIMETYPE_AUDIO_OPUS in types(true) && MediaFormat.MIMETYPE_AUDIO_OPUS in types(false)
        }.getOrDefault(false)
    }
}

private const val TAG = "OpusCodec"
private const val FRAME_US = 20_000L

/** Opus encoder on MediaCodec (c2.android.opus.encoder, Android 10+). */
class OpusEncoder(bitrate: Int = 24000) : FrameEncoder {
    private val codec: MediaCodec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
    private val info = MediaCodec.BufferInfo()
    private var ptsUs = 0L

    init {
        val fmt = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, OpusFormat.SAMPLE_RATE, 1)
        fmt.setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
        fmt.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, OpusFormat.FRAME_SAMPLES * 2 * 4)
        fmt.setInteger(MediaFormat.KEY_COMPLEXITY, 5)
        codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        codec.start()
    }

    @Synchronized
    override fun encode(pcm: ShortArray): List<ByteArray> {
        val out = ArrayList<ByteArray>(1)
        val idx = codec.dequeueInputBuffer(10_000)
        if (idx >= 0) {
            val buf = codec.getInputBuffer(idx)!!
            buf.clear()
            buf.order(ByteOrder.LITTLE_ENDIAN).asShortBuffer().put(pcm)
            codec.queueInputBuffer(idx, 0, pcm.size * 2, ptsUs, 0)
            ptsUs += FRAME_US
        } else {
            Log.w(TAG, "encoder input full, frame dropped")
        }
        // The codec works asynchronously: wait briefly for this frame's packet, collect whatever is ready.
        var timeout = 5_000L
        while (true) {
            val o = codec.dequeueOutputBuffer(info, timeout)
            if (o == MediaCodec.INFO_TRY_AGAIN_LATER) break
            if (o < 0) continue // format/buffers changed
            if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0 && info.size > 0) {
                val b = codec.getOutputBuffer(o)!!
                b.position(info.offset).limit(info.offset + info.size)
                out += ByteArray(info.size).also { b.get(it) }
            }
            codec.releaseOutputBuffer(o, false)
            timeout = 0
        }
        return out
    }

    @Synchronized
    override fun close() {
        runCatching { codec.stop() }
        codec.release()
    }
}

/** Opus decoder on MediaCodec. Output is 48 kHz mono 16-bit (stereo output is downmixed). */
class OpusDecoder : FrameDecoder {
    private val codec: MediaCodec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
    private val info = MediaCodec.BufferInfo()
    private var ptsUs = 0L
    private var channels = 1

    init {
        val fmt = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, OpusFormat.SAMPLE_RATE, 1)
        // We join a running stream: no pre-skip, so no audio is thrown away at the start.
        fmt.setByteBuffer("csd-0", java.nio.ByteBuffer.wrap(OpusFormat.opusHead(1, 0)))
        fmt.setByteBuffer("csd-1", java.nio.ByteBuffer.wrap(OpusFormat.nanosLE(0)))
        fmt.setByteBuffer("csd-2", java.nio.ByteBuffer.wrap(OpusFormat.nanosLE(80_000_000)))
        codec.configure(fmt, null, null, 0)
        codec.start()
    }

    @Synchronized
    override fun decode(packet: ByteArray): ShortArray {
        if (packet.isEmpty()) return ShortArray(0)
        val idx = codec.dequeueInputBuffer(10_000)
        if (idx >= 0) {
            val buf = codec.getInputBuffer(idx)!!
            buf.clear()
            buf.put(packet)
            codec.queueInputBuffer(idx, 0, packet.size, ptsUs, 0)
            val d = OpusFormat.packetDurationUs(packet)
            ptsUs += if (d > 0) d.toLong() else FRAME_US
        } else {
            Log.w(TAG, "decoder input full, packet dropped")
        }
        var result = ShortArray(0)
        var timeout = 5_000L
        while (true) {
            val o = codec.dequeueOutputBuffer(info, timeout)
            if (o == MediaCodec.INFO_TRY_AGAIN_LATER) break
            if (o == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                channels = codec.outputFormat.getInteger(MediaFormat.KEY_CHANNEL_COUNT, 1)
                continue
            }
            if (o < 0) continue
            if (info.size > 0) {
                val b = codec.getOutputBuffer(o)!!.order(ByteOrder.LITTLE_ENDIAN)
                b.position(info.offset).limit(info.offset + info.size)
                val sb = b.asShortBuffer()
                val samples = ShortArray(sb.remaining()).also { sb.get(it) }
                result += if (channels == 2) downmix(samples) else samples
            }
            codec.releaseOutputBuffer(o, false)
            timeout = 0
        }
        return result
    }

    private fun downmix(s: ShortArray) = ShortArray(s.size / 2) { ((s[2 * it] + s[2 * it + 1]) / 2).toShort() }

    @Synchronized
    override fun close() {
        runCatching { codec.stop() }
        codec.release()
    }
}
