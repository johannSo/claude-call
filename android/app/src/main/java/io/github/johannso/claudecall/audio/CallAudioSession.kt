package io.github.johannso.claudecall.audio

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import io.github.johannso.claudecall.net.ApiClient
import io.github.johannso.claudecall.net.ClientMessage
import io.github.johannso.claudecall.net.Phase
import io.github.johannso.claudecall.net.ServerMessage
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString

/** Backoff for re-connecting the audio WebSocket. The server keeps a dropped call for 15 s. */
class ReconnectPolicy(private val windowMs: Long = 14_000) {
    fun delayMs(attempt: Int): Long = when (attempt) {
        0 -> 0
        1 -> 300
        2 -> 1_000
        else -> 2_000
    }

    fun shouldGiveUp(sinceDropMs: Long): Boolean = sinceDropMs >= windowMs
}

/**
 * End reason for an audio upgrade the server refused with [code], or null if the failure is
 * worth a reconnect. 401: unpaired; 404/410: the call is gone; 409: another device answered.
 */
fun upgradeFailureEndReason(code: Int?): String? = when (code) {
    401 -> "unauthorized"
    404, 410 -> "call_gone"
    409 -> "answered_elsewhere"
    else -> null
}

sealed interface SessionEvent {
    /** The WebSocket is up (first time or after a reconnect). */
    data object Connected : SessionEvent
    data class Reconnecting(val attempt: Int) : SessionEvent
    data class Message(val msg: ServerMessage) : SessionEvent

    /** The session is over. [byServer] = the server said bye; otherwise we lost it or hung up. */
    data class Ended(val reason: String, val byServer: Boolean) : SessionEvent
    data class Error(val message: String) : SessionEvent
}

/**
 * Audio connection of one answered call: WebSocket + codec + microphone/speaker.
 * Connecting counts as answering on the server. Events are delivered on the main thread.
 */
class CallAudioSession(
    private val context: Context,
    private val api: ApiClient,
    private val callId: String,
    private val onEvent: (SessionEvent) -> Unit,
    private val codec: WireCodec = WireCodec.best(),
) {
    private val main = Handler(Looper.getMainLooper())
    private val policy = ReconnectPolicy()
    private val jitter = JitterBuffer(codec.frameSamples)
    private val tone = ThinkingTone(codec.sampleRate)
    private val encoder = newEncoder(codec)
    private val decoder = newDecoder(codec)
    private val io = AudioIo(codec.sampleRate, jitter, ::onMicFrame, ::idleFill) { msg -> post(SessionEvent.Error(msg)) }

    private val lock = Any()
    private var ws: WebSocket? = null
    private var generation = 0
    private var connected = false
    private var finished = false
    private var attempt = 0
    private var droppedAt = 0L
    @Volatile private var lastRx = 0L
    @Volatile private var phase: Phase? = null
    @Volatile private var muted = false
    private var network: Network? = null
    private var netCallbackRegistered = false

    val micLevel: Double get() = io.micLevel

    fun start() {
        Log.i(TAG, "start call=$callId codec=${codec.wireName}")
        io.start()
        connect()
        main.postDelayed(heartbeat, HEARTBEAT_MS)
        registerNetworkCallback()
    }

    fun setMuted(on: Boolean) {
        muted = on
        io.muted = on
        synchronized(lock) { if (connected) ws?.send(ClientMessage.mute(on)) }
    }

    /** Hang up from the phone: tell the server, then tear down. */
    fun hangup() {
        if (Looper.myLooper() != Looper.getMainLooper()) return main.post { hangup() }.let {}
        val sock = synchronized(lock) {
            if (finished) return
            finished = true
            ws
        }
        sock?.send(ClientMessage.HANGUP)
        sock?.close(1000, "hangup")
        teardown()
    }

    /** Stops everything without telling the server (it already knows, or we give up). */
    fun close() {
        if (Looper.myLooper() != Looper.getMainLooper()) return main.post { close() }.let {}
        val sock = synchronized(lock) {
            finished = true
            ws
        }
        sock?.close(1000, "closed")
        teardown()
    }

    private var tornDown = false

    private fun teardown() {
        if (tornDown) return
        tornDown = true
        main.removeCallbacks(heartbeat)
        unregisterNetworkCallback()
        io.stop()
        runCatching { encoder.close() }
        runCatching { decoder.close() }
    }

    // --- connection ---

    private fun connect() {
        val gen = synchronized(lock) {
            if (finished) return
            generation++
            generation
        }
        Log.i(TAG, "connecting (gen=$gen, attempt=$attempt)")
        val sock = api.openAudio(callId, Listener(gen))
        synchronized(lock) { ws = sock }
    }

    private inner class Listener(private val gen: Int) : WebSocketListener() {
        private fun current() = synchronized(lock) { gen == generation && !finished }

        override fun onOpen(webSocket: WebSocket, response: Response) {
            if (!current()) {
                webSocket.close(1000, "stale")
                return
            }
            webSocket.send(ClientMessage.hello(codec.wireName))
            if (muted) webSocket.send(ClientMessage.mute(true))
            synchronized(lock) {
                connected = true
                attempt = 0
                droppedAt = 0
            }
            lastRx = SystemClock.elapsedRealtime()
            post(SessionEvent.Connected)
        }

        override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
            if (!current()) return
            lastRx = SystemClock.elapsedRealtime()
            val pcm = runCatching { decoder.decode(bytes.toByteArray()) }.getOrElse {
                Log.w(TAG, "decode failed", it)
                return
            }
            if (pcm.isNotEmpty()) jitter.push(pcm)
        }

        override fun onMessage(webSocket: WebSocket, text: String) {
            if (!current()) return
            lastRx = SystemClock.elapsedRealtime()
            val msg = ServerMessage.parse(text) ?: return
            when (msg) {
                is ServerMessage.StopPlayback -> jitter.clear()
                is ServerMessage.State -> {
                    if (msg.phase == Phase.THINKING && phase != Phase.THINKING) tone.reset()
                    phase = msg.phase
                }
                is ServerMessage.Bye -> {
                    synchronized(lock) { finished = true }
                    webSocket.close(1000, "bye")
                    teardownAsync()
                    post(SessionEvent.Ended(msg.reason, byServer = true))
                    return
                }
                is ServerMessage.Pong -> return
                else -> {}
            }
            post(SessionEvent.Message(msg))
        }

        override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
            webSocket.close(1000, null)
        }

        override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = dropped(gen, "closed $code $reason")

        override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
            val endReason = upgradeFailureEndReason(response?.code)
            if (endReason != null) {
                // The call is gone on the server (ended while we were away), another device
                // answered it, or we're unpaired: reconnecting would not help.
                if (current()) {
                    synchronized(lock) { finished = true }
                    teardownAsync()
                    post(SessionEvent.Ended(endReason, byServer = false))
                }
                return
            }
            dropped(gen, "failure ${t.javaClass.simpleName}: ${t.message}")
        }
    }

    private fun dropped(gen: Int, why: String) {
        val now = SystemClock.elapsedRealtime()
        val delay: Long
        synchronized(lock) {
            if (gen != generation || finished) return
            Log.w(TAG, "audio connection dropped: $why")
            connected = false
            ws = null
            if (droppedAt == 0L) droppedAt = now
            if (policy.shouldGiveUp(now - droppedAt)) {
                finished = true
                delay = -1
            } else {
                delay = policy.delayMs(attempt)
                attempt++
            }
        }
        jitter.clear()
        if (delay < 0) {
            teardownAsync()
            post(SessionEvent.Ended("connection_lost", byServer = false))
            return
        }
        post(SessionEvent.Reconnecting(attempt))
        main.postDelayed({ connect() }, delay)
    }

    private fun teardownAsync() = main.post { teardown() }

    /** Sends a ping every few seconds and kills a connection that has gone quiet (dead NAT, Wi-Fi switch). */
    private val heartbeat = object : Runnable {
        override fun run() {
            val sock = synchronized(lock) { if (finished) null else if (connected) ws else null }
            if (sock != null) {
                if (SystemClock.elapsedRealtime() - lastRx > DEAD_MS) {
                    Log.w(TAG, "no data for ${DEAD_MS} ms, reconnecting")
                    sock.cancel()
                } else {
                    sock.send(ClientMessage.PING)
                }
            }
            synchronized(lock) { if (!finished) main.postDelayed(this, HEARTBEAT_MS) }
        }
    }

    // --- audio ---

    private fun onMicFrame(frame: ShortArray) {
        val packets = runCatching { encoder.encode(frame) }.getOrElse {
            Log.w(TAG, "encode failed", it)
            return
        }
        val sock = synchronized(lock) { if (connected) ws else null } ?: return
        for (p in packets) sock.send(p.toByteString())
    }

    private fun idleFill(out: ShortArray): Boolean {
        if (phase != Phase.THINKING) return false
        tone.fill(out)
        return true
    }

    // --- network changes: reconnect right away instead of waiting for the old socket to time out ---

    private val netCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(n: Network) {
            val previous = network
            network = n
            if (previous != null && previous != n) {
                Log.i(TAG, "default network changed, reconnecting")
                val sock = synchronized(lock) { if (finished) null else ws }
                sock?.cancel()
            }
        }
    }

    private fun registerNetworkCallback() {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return
        runCatching {
            cm.registerDefaultNetworkCallback(netCallback, main)
            netCallbackRegistered = true
        }
    }

    private fun unregisterNetworkCallback() {
        if (!netCallbackRegistered) return
        netCallbackRegistered = false
        runCatching { context.getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(netCallback) }
    }

    private fun post(e: SessionEvent) = main.post { onEvent(e) }

    private companion object {
        const val TAG = "CallAudio"
        const val HEARTBEAT_MS = 4_000L
        const val DEAD_MS = 12_000L
    }
}
