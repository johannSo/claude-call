package io.github.johannso.claudecall.telecom

import android.content.Context
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build
import android.telecom.DisconnectCause
import android.util.Log
import io.github.johannso.claudecall.audio.CallAudioSession
import io.github.johannso.claudecall.audio.SessionEvent
import io.github.johannso.claudecall.net.Agent
import io.github.johannso.claudecall.net.ApiClient
import io.github.johannso.claudecall.net.ApiException
import io.github.johannso.claudecall.net.PushPayload
import io.github.johannso.claudecall.net.ServerMessage
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/**
 * The one place that knows about the current call: ringing, answering, the audio session, Telecom,
 * the foreground service and the notifications. All state changes happen on the main thread.
 */
class CallController(
    private val context: Context,
    private val api: suspend () -> ApiClient?,
    private val notifications: CallNotifications,
    private val telecom: TelecomBridge,
    private val ringtone: () -> String,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val _state = MutableStateFlow(CallUi())
    val state: StateFlow<CallUi> = _state.asStateFlow()

    private var session: CallAudioSession? = null
    private var telecomCall: TelecomBridge.Call? = null
    private var expiryJob: Job? = null
    private var resetJob: Job? = null
    private var legacyAudio: LegacyAudio? = null

    /** Calls we have already dealt with; late or repeated pushes for them are ignored. */
    private val handled = LinkedHashSet<String>()

    val micLevel: Double get() = session?.micLevel ?: 0.0

    // --- input from push and the app ---

    fun onPush(p: PushPayload) = scope.launch {
        when (p) {
            is PushPayload.IncomingCall -> {
                val exp = p.expiresAt?.toEpochMilli() ?: (System.currentTimeMillis() + 45_000)
                if (exp < System.currentTimeMillis()) {
                    Log.i(TAG, "ignoring expired call ${p.callId}")
                    return@launch
                }
                ring(p.callId, p.reason, p.agent, exp)
            }
            is PushPayload.CancelCall -> {
                val st = _state.value
                if (st.callId == p.callId && st.status == CallStatus.RINGING) {
                    finish(p.reason.ifBlank { "no_answer" }, missed = cancelIsMissed(p.reason))
                }
                handled += p.callId
            }
            is PushPayload.Test -> {}
        }
    }

    /** Asks the server whether a call is waiting for us (app start, or a push that never came). */
    fun checkServer() = scope.launch {
        val client = api() ?: return@launch
        val snap = runCatching { client.activeCall() }.getOrNull() ?: return@launch
        val st = _state.value
        if (st.callId == snap.id || snap.id in handled) return@launch
        when (snap.status) {
            "ringing" -> ring(snap.id, snap.reason, snap.agent, System.currentTimeMillis() + 30_000)
            "active" -> if (!st.live) {
                // We crashed or were killed during the call: pick it up again.
                _state.value = CallUi(CallStatus.CONNECTING, snap.id, snap.reason, snap.agent, startedAt = System.currentTimeMillis())
                startSession(snap.id)
            }
        }
    }

    private fun ring(callId: String, reason: String, agent: Agent, expiresAt: Long) {
        val st = _state.value
        if (callId in handled || st.callId == callId && st.live) return
        if (st.live) {
            Log.w(TAG, "already in a call, ignoring $callId")
            return
        }
        Log.i(TAG, "ringing $callId")
        resetJob?.cancel()
        _state.value = CallUi(CallStatus.RINGING, callId, reason, agent, expiresAt = expiresAt)
        if (!CallService.sync(context)) {
            notifications.showIncoming(notifications.incoming(callId, reason, agent, expiresAt, ringtone()))
        }
        telecomCall = telecom.addIncoming(scope, callId, agent, telecomCallbacks(callId))
        expiryJob?.cancel()
        expiryJob = scope.launch {
            delay(expiresAt - System.currentTimeMillis() + 3_000)
            if (_state.value.callId == callId && _state.value.status == CallStatus.RINGING) finish("no_answer", missed = true)
        }
    }

    /**
     * Answers. Called from the call screen (also after a notification tap that restarted the app, hence
     * the explicit id, reason and agent).
     */
    fun answer(callId: String, reason: String, agent: Agent) = scope.launch {
        val st = _state.value
        if (st.callId == callId && st.inCall) return@launch
        if (st.callId != callId && st.live) return@launch
        if (callId in handled) return@launch
        answerNow(callId, reason.ifBlank { st.reason }, agent, fromTelecom = false)
    }

    private fun answerNow(callId: String, reason: String, agent: Agent, fromTelecom: Boolean) {
        Log.i(TAG, "answering $callId")
        expiryJob?.cancel()
        val prev = _state.value.takeIf { it.callId == callId }
        _state.value = CallUi(
            CallStatus.CONNECTING, callId, reason, agent, startedAt = System.currentTimeMillis(),
            // Telecom reports the endpoints while it is still ringing; keep them.
            routes = prev?.routes.orEmpty(), route = prev?.route,
        )
        notifications.cancelIncoming()
        CallService.sync(context)
        val tc = telecomCall
        if (tc != null) {
            if (!fromTelecom) tc.answer()
        } else {
            legacyAudio = LegacyAudio(context).also { it.start() }
            publishLegacyRoutes()
        }
        scope.launch {
            val client = api()
            if (client == null) {
                finish("unauthorized")
                return@launch
            }
            try {
                client.accept(callId)
            } catch (e: ApiException) {
                if (e.code == 409) {
                    finish("answered_elsewhere")
                    return@launch
                }
                if (e.code == 404 || e.code == 410) {
                    finish("call_gone")
                    return@launch
                }
            } catch (e: Exception) {
                Log.w(TAG, "accept failed, connecting anyway", e)
            }
            if (_state.value.callId == callId && _state.value.status == CallStatus.CONNECTING) startSession(callId)
        }
    }

    private suspend fun startSession(callId: String) {
        val client = api() ?: return finish("unauthorized")
        session?.close()
        session = CallAudioSession(context, client, callId, { onSession(callId, it) }).also { it.start() }
        if (_state.value.muted) session?.setMuted(true)
    }

    fun decline(callId: String) = scope.launch {
        val st = _state.value
        if (st.callId != callId || st.status != CallStatus.RINGING) {
            // Possibly a stale notification after the app was restarted: still tell the server.
            if (callId !in handled) launchQuietly { api()?.decline(callId) }
            handled += callId
            notifications.cancelIncoming()
            return@launch
        }
        launchQuietly { api()?.decline(callId) }
        finish("declined")
    }

    fun hangup(callId: String? = _state.value.callId) = scope.launch {
        val st = _state.value
        if (callId == null || st.callId != callId) {
            notifications.cancelOngoing()
            return@launch
        }
        when (st.status) {
            CallStatus.RINGING -> {
                launchQuietly { api()?.decline(callId) }
                finish("declined")
            }
            CallStatus.CONNECTING, CallStatus.ACTIVE -> {
                session?.hangup()
                session = null
                launchQuietly { api()?.hangup(callId) }
                finish("user_hung_up")
            }
            else -> {}
        }
    }

    fun setMuted(on: Boolean) {
        session?.setMuted(on)
        _state.update { it.copy(muted = on) }
    }

    fun selectRoute(route: AudioRoute) {
        telecomCall?.route(route.id) ?: run {
            legacyAudio?.select(route)
            publishLegacyRoutes()
        }
    }

    fun clearError() = _state.update { it.copy(error = null) }

    // --- session and Telecom events ---

    private fun onSession(callId: String, e: SessionEvent) {
        if (_state.value.callId != callId || !_state.value.inCall) return
        when (e) {
            SessionEvent.Connected -> _state.update {
                it.copy(status = CallStatus.ACTIVE, connected = true, reconnecting = false)
            }
            is SessionEvent.Reconnecting -> _state.update { it.copy(connected = false, reconnecting = true) }
            is SessionEvent.Error -> _state.update { it.copy(error = e.message) }
            is SessionEvent.Ended -> {
                session = null
                finish(e.reason)
            }
            is SessionEvent.Message -> when (val m = e.msg) {
                is ServerMessage.Hello -> _state.update { it.copy(reason = m.reason.ifBlank { it.reason }, agent = m.agent ?: it.agent) }
                is ServerMessage.State -> _state.update { it.copy(phase = m.phase) }
                is ServerMessage.UttStart -> _state.update { it.copy(speaking = m.text) }
                ServerMessage.UttEnd -> _state.update { it.copy(speaking = null) }
                ServerMessage.StopPlayback -> _state.update { it.copy(speaking = null) }
                is ServerMessage.Transcript -> _state.update {
                    it.copy(transcript = it.transcript + TranscriptEntry(m.role, m.text, m.interrupted))
                }
                else -> {}
            }
        }
    }

    private fun telecomCallbacks(callId: String) = object : TelecomBridge.Callbacks {
        override fun onAnswered() {
            scope.launch {
                val st = _state.value
                if (st.callId == callId && st.status == CallStatus.RINGING) answerNow(callId, st.reason, st.agent, fromTelecom = true)
            }
        }

        override fun onDisconnected(cause: DisconnectCause) {
            scope.launch {
                val st = _state.value
                if (st.callId != callId || !st.live) return@launch
                Log.i(TAG, "Telecom disconnected: $cause")
                if (st.status == CallStatus.RINGING) decline(callId) else hangup(callId)
            }
        }

        override fun onRoutes(routes: List<AudioRoute>, current: AudioRoute?) {
            scope.launch { if (_state.value.callId == callId) _state.update { it.copy(routes = routes, route = current) } }
        }

        override fun onFailed(e: Throwable) {
            scope.launch {
                if (_state.value.callId != callId) return@launch
                telecomCall = null
                if (_state.value.inCall && legacyAudio == null) {
                    legacyAudio = LegacyAudio(context).also { it.start() }
                    publishLegacyRoutes()
                }
            }
        }
    }

    private fun publishLegacyRoutes() {
        val la = legacyAudio ?: return
        _state.update { it.copy(routes = la.routes(), route = la.current()) }
    }

    // --- ending ---

    private fun finish(reason: String, missed: Boolean = false) {
        val st = _state.value
        val callId = st.callId ?: return
        if (st.status == CallStatus.ENDED || st.status == CallStatus.IDLE) return
        Log.i(TAG, "call $callId ended: $reason")
        handled += callId
        while (handled.size > 50) handled.remove(handled.first())
        expiryJob?.cancel()
        session?.close()
        session = null
        telecomCall?.disconnect(
            when {
                reason == "declined" -> DisconnectCause.REJECTED
                missed -> DisconnectCause.MISSED
                reason == "user_hung_up" -> DisconnectCause.LOCAL
                else -> DisconnectCause.REMOTE
            },
        )
        telecomCall = null
        legacyAudio?.stop()
        legacyAudio = null
        _state.value = st.copy(status = CallStatus.ENDED, endReason = reason, speaking = null, connected = false)
        CallService.sync(context)
        notifications.cancelIncoming()
        notifications.cancelOngoing()
        if (missed) notifications.showMissed(st.reason, st.agent)
        resetJob?.cancel()
        resetJob = scope.launch {
            delay(4_000)
            if (_state.value.callId == callId && _state.value.status == CallStatus.ENDED) _state.value = CallUi()
        }
    }

    private fun launchQuietly(block: suspend () -> Unit) = scope.launch {
        runCatching { block() }.onFailure { Log.w(TAG, "request failed", it) }
    }

    private companion object {
        const val TAG = "CallController"
    }
}

/**
 * Audio mode and routing without Telecom (when Telecom refused the call): plain AudioManager.
 */
private class LegacyAudio(context: Context) {
    private val am = context.getSystemService(AudioManager::class.java)
    private var previousMode = AudioManager.MODE_NORMAL

    fun start() {
        previousMode = am.mode
        am.mode = AudioManager.MODE_IN_COMMUNICATION
    }

    fun stop() {
        if (Build.VERSION.SDK_INT >= 31) am.clearCommunicationDevice() else @Suppress("DEPRECATION") { am.isSpeakerphoneOn = false }
        am.mode = previousMode
    }

    fun routes(): List<AudioRoute> = if (Build.VERSION.SDK_INT >= 31) {
        am.availableCommunicationDevices.mapNotNull { it.toRoute() }.distinctBy { it.type }
    } else {
        listOf(AudioRoute("earpiece", "Hörer", RouteType.EARPIECE), AudioRoute("speaker", "Lautsprecher", RouteType.SPEAKER))
    }

    fun current(): AudioRoute? = if (Build.VERSION.SDK_INT >= 31) {
        am.communicationDevice?.toRoute()
    } else {
        @Suppress("DEPRECATION")
        if (am.isSpeakerphoneOn) routes()[1] else routes()[0]
    }

    fun select(route: AudioRoute) {
        if (Build.VERSION.SDK_INT >= 31) {
            am.availableCommunicationDevices.firstOrNull { it.id.toString() == route.id }?.let { am.setCommunicationDevice(it) }
        } else {
            @Suppress("DEPRECATION")
            am.isSpeakerphoneOn = route.type == RouteType.SPEAKER
        }
    }

    private fun AudioDeviceInfo.toRoute(): AudioRoute? {
        val t = when (type) {
            AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> RouteType.EARPIECE
            AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> RouteType.SPEAKER
            AudioDeviceInfo.TYPE_BLUETOOTH_SCO, AudioDeviceInfo.TYPE_BLE_HEADSET -> RouteType.BLUETOOTH
            AudioDeviceInfo.TYPE_WIRED_HEADSET, AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_USB_HEADSET -> RouteType.WIRED
            else -> return null
        }
        val name = when (t) {
            RouteType.EARPIECE -> "Hörer"
            RouteType.SPEAKER -> "Lautsprecher"
            else -> productName?.toString()?.ifBlank { null } ?: "Headset"
        }
        return AudioRoute(id.toString(), name, t)
    }
}
