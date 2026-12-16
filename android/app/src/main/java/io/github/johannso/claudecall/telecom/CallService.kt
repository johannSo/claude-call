package io.github.johannso.claudecall.telecom

import android.Manifest
import android.annotation.SuppressLint
import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.IBinder
import android.util.Log
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import io.github.johannso.claudecall.App

/**
 * Foreground service that keeps the process alive while a call rings or runs.
 *
 * It holds no logic of its own: it mirrors [CallController.state]. Ringing runs as type phoneCall;
 * once answered it adds microphone. Everything happens on the main thread, so [sync] and the service
 * callbacks cannot race.
 */
class CallService : Service() {
    private var shownStatus: CallStatus? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
    }

    override fun onDestroy() {
        if (instance === this) instance = null
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        update()
        return START_NOT_STICKY
    }

    /** Re-posts the foreground notification for the controller's current state, or stops. */
    fun update() {
        val graph = App.graph(this)
        val st = graph.calls.state.value
        val callId = st.callId
        when {
            st.status == CallStatus.RINGING && callId != null -> {
                if (shownStatus != CallStatus.RINGING) {
                    foreground(
                        CallNotifications.ID_INCOMING,
                        graph.notifications.incoming(callId, st.reason, st.agent, st.expiresAt, graph.ringtone),
                        ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL,
                    )
                }
            }
            st.inCall && callId != null -> {
                if (shownStatus != CallStatus.ACTIVE) {
                    val mic = ContextCompat.checkSelfPermission(this, Manifest.permission.RECORD_AUDIO) ==
                        PackageManager.PERMISSION_GRANTED
                    val types = ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL or
                        (if (mic) ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE else 0)
                    val n = graph.notifications.ongoing(callId, st.reason, st.agent, st.startedAt.takeIf { it > 0 } ?: System.currentTimeMillis())
                    if (!foreground(CallNotifications.ID_ONGOING, n, types) && mic) {
                        // Not allowed to use the microphone from here (app not visible): keep the call type.
                        foreground(CallNotifications.ID_ONGOING, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL)
                    }
                    graph.notifications.cancelIncoming()
                    shownStatus = CallStatus.ACTIVE
                }
            }
            else -> {
                // startForegroundService() demands a startForeground() even if we are already done.
                if (shownStatus == null) {
                    foreground(CallNotifications.ID_ONGOING, graph.notifications.ending(), ServiceInfo.FOREGROUND_SERVICE_TYPE_PHONE_CALL)
                }
                shutdown()
            }
        }
    }

    @SuppressLint("InlinedApi")
    private fun foreground(id: Int, n: Notification, types: Int): Boolean = try {
        ServiceCompat.startForeground(this, id, n, types)
        if (id == CallNotifications.ID_INCOMING) shownStatus = CallStatus.RINGING
        true
    } catch (e: Exception) {
        Log.w(TAG, "startForeground(types=$types) failed", e)
        false
    }

    private fun shutdown() {
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        shownStatus = null
        stopSelf()
    }

    companion object {
        private const val TAG = "CallService"
        private var instance: CallService? = null

        /**
         * Brings the service in line with the controller state. Returns false if the service could not
         * be started (Android forbids starting it from the background), so the caller can fall back to a
         * plain notification.
         */
        fun sync(context: Context): Boolean {
            val st = App.graph(context).calls.state.value
            instance?.let {
                it.update()
                return true
            }
            if (!st.live) return true
            return try {
                ContextCompat.startForegroundService(context, Intent(context, CallService::class.java))
                true
            } catch (e: Exception) {
                Log.w(TAG, "cannot start foreground service", e)
                false
            }
        }
    }
}
