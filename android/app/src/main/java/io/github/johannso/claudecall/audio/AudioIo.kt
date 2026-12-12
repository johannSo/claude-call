package io.github.johannso.claudecall.audio

import android.annotation.SuppressLint
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.media.audiofx.AcousticEchoCanceler
import android.media.audiofx.AutomaticGainControl
import android.media.audiofx.NoiseSuppressor
import android.os.Process
import android.util.Log

/**
 * Microphone and speaker for one call.
 *
 * The microphone thread delivers one frame every 20 ms to [onMicFrame], always, also while muted
 * (then the frame is silence): the server's voice detection needs an unbroken stream.
 * The speaker thread plays from [jitter]; when that is empty it asks [idleFill] for comfort audio
 * (the thinking tone) and otherwise plays silence, which keeps the track running without gaps.
 */
class AudioIo(
    private val sampleRate: Int,
    private val jitter: JitterBuffer,
    private val onMicFrame: (ShortArray) -> Unit,
    private val idleFill: (ShortArray) -> Boolean,
    private val onError: (String) -> Unit,
) {
    private val frame = sampleRate / 50

    @Volatile var muted = false
    @Volatile private var running = false
    private var micThread: Thread? = null
    private var spkThread: Thread? = null

    /** RMS of the last microphone frame (0..1), for the level indicator. */
    @Volatile var micLevel = 0.0
        private set

    fun start() {
        if (running) return
        running = true
        micThread = Thread(::micLoop, "cc-mic").apply { start() }
        spkThread = Thread(::speakerLoop, "cc-speaker").apply { start() }
    }

    fun stop() {
        running = false
        micThread?.join(500)
        spkThread?.join(500)
        micThread = null
        spkThread = null
    }

    @SuppressLint("MissingPermission") // checked before a call is answered
    private fun micLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val minBuf = AudioRecord.getMinBufferSize(sampleRate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val rec = try {
            AudioRecord(
                MediaRecorder.AudioSource.VOICE_COMMUNICATION, sampleRate, AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT, maxOf(minBuf, frame * 2 * 6),
            )
        } catch (e: Exception) {
            onError("Mikrofon nicht verfügbar: ${e.message}")
            return
        }
        if (rec.state != AudioRecord.STATE_INITIALIZED) {
            rec.release()
            onError("Mikrofon nicht verfügbar")
            return
        }
        val effects = buildList {
            val s = rec.audioSessionId
            if (AcousticEchoCanceler.isAvailable()) AcousticEchoCanceler.create(s)?.also { it.enabled = true; add(it) }
            if (NoiseSuppressor.isAvailable()) NoiseSuppressor.create(s)?.also { it.enabled = true; add(it) }
            if (AutomaticGainControl.isAvailable()) AutomaticGainControl.create(s)?.also { it.enabled = true; add(it) }
        }
        Log.i(TAG, "mic ${sampleRate} Hz, effects: ${effects.joinToString { it.javaClass.simpleName }.ifEmpty { "keine" }}")
        val buf = ShortArray(frame)
        try {
            rec.startRecording()
            while (running) {
                var off = 0
                while (off < frame && running) {
                    val n = rec.read(buf, off, frame - off, AudioRecord.READ_BLOCKING)
                    if (n < 0) {
                        onError("Mikrofon-Fehler $n")
                        return
                    }
                    off += n
                }
                if (!running) break
                if (muted) buf.fill(0)
                micLevel = Pcm.rms(buf)
                onMicFrame(buf.copyOf())
            }
        } catch (e: Exception) {
            Log.e(TAG, "mic loop", e)
            onError("Mikrofon-Fehler: ${e.message}")
        } finally {
            runCatching { rec.stop() }
            effects.forEach { runCatching { it.release() } }
            rec.release()
        }
    }

    private fun speakerLoop() {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val minBuf = AudioTrack.getMinBufferSize(sampleRate, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val track = try {
            AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_VOICE_COMMUNICATION)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build(),
                )
                .setAudioFormat(
                    AudioFormat.Builder().setSampleRate(sampleRate).setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build(),
                )
                .setBufferSizeInBytes(maxOf(minBuf, frame * 2 * 2))
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .build()
        } catch (e: Exception) {
            onError("Lautsprecher nicht verfügbar: ${e.message}")
            return
        }
        val buf = ShortArray(frame)
        try {
            track.play()
            while (running) {
                if (!jitter.poll(buf) && !idleFill(buf)) buf.fill(0)
                var off = 0
                while (off < frame && running) {
                    val n = track.write(buf, off, frame - off, AudioTrack.WRITE_BLOCKING)
                    if (n < 0) {
                        Log.w(TAG, "track write $n")
                        break
                    }
                    off += n
                }
            }
        } catch (e: Exception) {
            Log.e(TAG, "speaker loop", e)
        } finally {
            runCatching { track.pause(); track.flush(); track.stop() }
            track.release()
        }
    }

    private companion object {
        const val TAG = "AudioIo"
    }
}
