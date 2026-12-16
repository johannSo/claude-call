package io.github.johannso.claudecall.ui

import android.Manifest
import android.content.Context
import android.content.Intent
import android.media.AudioManager
import android.os.Bundle
import android.os.PowerManager
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.lifecycle.lifecycleScope
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.net.Agent
import io.github.johannso.claudecall.net.PushPayload
import io.github.johannso.claudecall.telecom.CallStatus
import io.github.johannso.claudecall.telecom.CallUi
import io.github.johannso.claudecall.telecom.RouteType
import io.github.johannso.claudecall.ui.theme.ClaudeCallTheme
import kotlinx.coroutines.launch
import java.time.Instant

/** Incoming and ongoing call, shown over the lock screen. */
class CallActivity : ComponentActivity() {
    private val controller get() = App.graph(this).calls
    private var pendingAnswer: Triple<String, String, Agent>? = null
    private val micDenied = mutableStateOf(false)
    private var proximity: PowerManager.WakeLock? = null

    private val micPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        val p = pendingAnswer ?: return@registerForActivityResult
        pendingAnswer = null
        if (ok) controller.answer(p.first, p.second, p.third) else micDenied.value = true
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        setShowWhenLocked(true)
        setTurnScreenOn(true)
        volumeControlStream = AudioManager.STREAM_VOICE_CALL
        handle(intent)
        setContent {
            ClaudeCallTheme(dark = true) {
                val st by controller.state.collectAsState()
                CallScreen(
                    state = st,
                    micDenied = micDenied.value,
                    micLevel = { controller.micLevel },
                    onAnswer = { st.callId?.let { answer(it, st.reason, st.agent) } },
                    onDecline = { st.callId?.let { controller.decline(it) } },
                    onHangup = { controller.hangup() },
                    onMute = { controller.setMuted(!st.muted) },
                    onRoute = controller::selectRoute,
                    onDismissError = controller::clearError,
                    onClose = { finish() },
                )
            }
        }
        lifecycleScope.launch {
            var seenLive = false
            controller.state.collect { st ->
                if (st.live) seenLive = true
                if (st.inCall) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                updateProximity(st)
                // Nothing (left) to show: back to wherever the user was.
                if (st.status == CallStatus.IDLE && (seenLive || intent?.getStringExtra(EXTRA_CALL_ID) == null)) finish()
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handle(intent)
    }

    override fun onDestroy() {
        proximity?.takeIf { it.isHeld }?.release()
        super.onDestroy()
    }

    private fun handle(intent: Intent?) {
        val callId = intent?.getStringExtra(EXTRA_CALL_ID) ?: return
        val reason = intent.getStringExtra(EXTRA_REASON).orEmpty()
        val agent = Agent.of(intent.getStringExtra(EXTRA_AGENT), intent.getStringExtra(EXTRA_AGENT_NAME)) ?: Agent.Claude
        val expiresAt = intent.getLongExtra(EXTRA_EXPIRES, 0)
        val st = controller.state.value
        // The app was killed while ringing and restarted by the notification: rebuild the ringing state.
        if (st.status == CallStatus.IDLE && expiresAt > System.currentTimeMillis()) {
            controller.onPush(PushPayload.IncomingCall(callId, reason, Instant.ofEpochMilli(expiresAt), null, agent))
        }
        if (intent.getBooleanExtra(EXTRA_ANSWER, false)) {
            intent.removeExtra(EXTRA_ANSWER)
            answer(callId, reason, agent)
        }
    }

    private fun answer(callId: String, reason: String, agent: Agent) {
        if (granted(Manifest.permission.RECORD_AUDIO)) {
            controller.answer(callId, reason, agent)
        } else {
            pendingAnswer = Triple(callId, reason, agent)
            micPermission.launch(Manifest.permission.RECORD_AUDIO)
        }
    }

    /** Screen off while the phone is at your ear (earpiece only). */
    private fun updateProximity(st: CallUi) {
        val want = st.inCall && (st.route == null || st.route.type == RouteType.EARPIECE)
        val pm = getSystemService(PowerManager::class.java)
        if (want && proximity == null && pm.isWakeLockLevelSupported(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK)) {
            proximity = pm.newWakeLock(PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK, "claudecall:proximity")
        }
        val wl = proximity ?: return
        if (want && !wl.isHeld) wl.acquire(4 * 60 * 60 * 1000L)
        if (!want && wl.isHeld) wl.release()
    }

    companion object {
        private const val EXTRA_CALL_ID = "call_id"
        private const val EXTRA_REASON = "reason"
        private const val EXTRA_AGENT = "agent"
        private const val EXTRA_AGENT_NAME = "agent_name"
        private const val EXTRA_EXPIRES = "expires_at"
        private const val EXTRA_ANSWER = "answer"

        fun intent(context: Context, callId: String, reason: String, agent: Agent, expiresAt: Long, answer: Boolean): Intent =
            Intent(context, CallActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                .setAction(if (answer) "answer" else "show")
                .putExtra(EXTRA_CALL_ID, callId)
                .putExtra(EXTRA_REASON, reason)
                .putExtra(EXTRA_AGENT, agent.id)
                .putExtra(EXTRA_AGENT_NAME, agent.name)
                .putExtra(EXTRA_EXPIRES, expiresAt)
                .putExtra(EXTRA_ANSWER, answer)

        fun open(context: Context): Intent = Intent(context, CallActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    }
}
