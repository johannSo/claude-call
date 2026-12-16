package io.github.johannso.claudecall.telecom

import android.content.Context
import android.net.Uri
import android.telecom.DisconnectCause
import android.util.Log
import androidx.core.telecom.CallAttributesCompat
import androidx.core.telecom.CallEndpointCompat
import androidx.core.telecom.CallsManager
import io.github.johannso.claudecall.net.Agent
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.job
import kotlinx.coroutines.launch

/**
 * The call as Android's Telecom sees it (self-managed VoIP call via core-telecom).
 *
 * Telecom gives us audio focus, the in-call audio mode, Bluetooth/speaker routing and lets headsets
 * and watches answer or end the call. If Telecom refuses the call, the controller carries on without it.
 */
class TelecomBridge(context: Context) {
    private val manager = CallsManager(context)
    private var registered = false

    fun register() {
        registered = runCatching {
            manager.registerAppWithTelecom(CallsManager.CAPABILITY_BASELINE)
            true
        }.getOrElse {
            Log.w(TAG, "Telecom registration failed", it)
            false
        }
    }

    interface Callbacks {
        /** Answered from outside the app (headset button, watch, car). */
        fun onAnswered()

        /** Ended from outside the app, or by Telecom itself. */
        fun onDisconnected(cause: DisconnectCause)
        fun onRoutes(routes: List<AudioRoute>, current: AudioRoute?)
        fun onFailed(e: Throwable)
    }

    internal sealed interface Action {
        data object Answer : Action
        data class Disconnect(val cause: Int) : Action
        data class Route(val id: String) : Action
    }

    /** One Telecom call. Actions are queued until Telecom has accepted the call. */
    inner class Call internal constructor(private val job: Job, private val actions: Channel<Action>) {
        fun answer() = actions.trySend(Action.Answer)
        fun disconnect(cause: Int) = actions.trySend(Action.Disconnect(cause))
        fun route(id: String) = actions.trySend(Action.Route(id))
        fun cancel() = job.cancel()
    }

    fun addIncoming(scope: CoroutineScope, callId: String, agent: Agent, cb: Callbacks): Call? {
        if (!registered) register()
        if (!registered) return null
        val actions = Channel<Action>(Channel.UNLIMITED)
        val job = scope.launch {
            val outer = coroutineContext.job
            var endpoints = emptyList<CallEndpointCompat>()
            var current: CallEndpointCompat? = null
            fun publish() = cb.onRoutes(endpoints.map { it.toRoute() }, current?.toRoute())
            try {
                manager.addCall(
                    CallAttributesCompat(
                        displayName = agent.name,
                        address = Uri.fromParts("claudecall", callId, null),
                        direction = CallAttributesCompat.DIRECTION_INCOMING,
                        callType = CallAttributesCompat.CALL_TYPE_AUDIO_CALL,
                        callCapabilities = 0,
                    ),
                    onAnswer = { cb.onAnswered() },
                    onDisconnect = { cause -> cb.onDisconnected(cause) },
                    onSetActive = {},
                    onSetInactive = {},
                ) {
                    launch {
                        availableEndpoints.collect {
                            endpoints = it
                            publish()
                        }
                    }
                    launch {
                        currentCallEndpoint.collect {
                            current = it
                            publish()
                        }
                    }
                    launch {
                        for (a in actions) {
                            when (a) {
                                Action.Answer -> Log.i(TAG, "answer: ${answer(CallAttributesCompat.CALL_TYPE_AUDIO_CALL)}")
                                is Action.Disconnect -> {
                                    Log.i(TAG, "disconnect: ${disconnect(DisconnectCause(a.cause))}")
                                    outer.cancel()
                                }
                                is Action.Route -> endpoints.firstOrNull { it.identifier.toString() == a.id }
                                    ?.let { Log.i(TAG, "route ${it.name}: ${requestEndpointChange(it)}") }
                            }
                        }
                    }
                }
            } catch (e: kotlinx.coroutines.CancellationException) {
                throw e
            } catch (e: Throwable) {
                Log.w(TAG, "Telecom addCall failed", e)
                cb.onFailed(e)
            }
        }
        return Call(job, actions)
    }

    private fun CallEndpointCompat.toRoute(): AudioRoute {
        val t = when (type) {
            CallEndpointCompat.TYPE_EARPIECE -> RouteType.EARPIECE
            CallEndpointCompat.TYPE_SPEAKER -> RouteType.SPEAKER
            CallEndpointCompat.TYPE_BLUETOOTH -> RouteType.BLUETOOTH
            CallEndpointCompat.TYPE_WIRED_HEADSET -> RouteType.WIRED
            else -> RouteType.OTHER
        }
        // The platform names follow the system language; Bluetooth keeps the device name.
        val label = when (t) {
            RouteType.EARPIECE -> "Hörer"
            RouteType.SPEAKER -> "Lautsprecher"
            RouteType.WIRED -> "Kopfhörer"
            else -> name.toString().ifBlank { "Bluetooth" }
        }
        return AudioRoute(id = identifier.toString(), name = label, type = t)
    }

    private companion object {
        const val TAG = "Telecom"
    }
}
