package io.github.johannso.claudecall.audio

/**
 * Small playout buffer for 16-bit mono audio from the server.
 *
 * Playback starts once [prefillFrames] frames (60 ms at the default) are queued, or once a shorter
 * tail has waited that long (the end of an utterance can be shorter than the prefill). When it runs
 * dry it goes back to buffering. If it ever holds more than [maxFrames], the oldest audio is dropped
 * so latency cannot grow without bound. Thread-safe: the network thread pushes, the audio thread polls.
 */
class JitterBuffer(
    val frameSize: Int,
    private val prefillFrames: Int = 3,
    maxFrames: Int = 50,
) {
    private val buf = ShortArray(frameSize * maxFrames)
    private var head = 0 // index of the oldest sample
    private var size = 0
    private var playing = false
    private var waitedPolls = 0

    var underruns = 0
        private set
    var dropped = 0
        private set

    /** Queued samples. */
    val level: Int @Synchronized get() = size
    val isPlaying: Boolean @Synchronized get() = playing

    @Synchronized
    fun push(pcm: ShortArray, offset: Int = 0, length: Int = pcm.size - offset) {
        var off = offset
        var len = length
        if (len > buf.size) { // more than we can hold at all: keep the newest part
            dropped += len - buf.size
            off += len - buf.size
            len = buf.size
        }
        val overflow = size + len - buf.size
        if (overflow > 0) {
            head = (head + overflow) % buf.size
            size -= overflow
            dropped += overflow
        }
        var tail = (head + size) % buf.size
        var remaining = len
        while (remaining > 0) {
            val n = minOf(remaining, buf.size - tail)
            System.arraycopy(pcm, off, buf, tail, n)
            off += n
            remaining -= n
            tail = (tail + n) % buf.size
        }
        size += len
    }

    /**
     * Fills [out] (length [frameSize]) with the next frame. Returns false (and leaves [out] untouched)
     * while buffering or when empty; the caller then plays silence or a comfort tone.
     */
    @Synchronized
    fun poll(out: ShortArray): Boolean {
        if (!playing) {
            if (size == 0) {
                waitedPolls = 0
                return false
            }
            waitedPolls++
            if (size >= prefillFrames * frameSize || waitedPolls > prefillFrames) {
                playing = true
            } else {
                return false
            }
        }
        if (size == 0) {
            playing = false
            waitedPolls = 0
            underruns++
            return false
        }
        val n = minOf(size, frameSize)
        var copied = 0
        while (copied < n) {
            val c = minOf(n - copied, buf.size - head)
            System.arraycopy(buf, head, out, copied, c)
            head = (head + c) % buf.size
            copied += c
        }
        size -= n
        if (n < frameSize) out.fill(0, n, frameSize)
        return true
    }

    /** Drops everything queued (barge-in: the user talked over Claude). */
    @Synchronized
    fun clear() {
        head = 0
        size = 0
        playing = false
        waitedPolls = 0
    }
}
