package io.github.johannso.claudecall.telecom

import io.github.johannso.claudecall.net.Agent
import io.github.johannso.claudecall.net.Phase

enum class CallStatus { IDLE, RINGING, CONNECTING, ACTIVE, ENDED }

enum class RouteType { EARPIECE, SPEAKER, BLUETOOTH, WIRED, OTHER }

data class AudioRoute(val id: String, val name: String, val type: RouteType)

data class TranscriptEntry(val role: String, val text: String, val interrupted: Boolean)

/** Everything the call screens show. One instance per call, replaced on every change. */
data class CallUi(
    val status: CallStatus = CallStatus.IDLE,
    val callId: String? = null,
    val reason: String = "",
    /** Who calls. */
    val agent: Agent = Agent.Claude,
    val expiresAt: Long = 0,
    val phase: Phase? = null,
    val connected: Boolean = false,
    val reconnecting: Boolean = false,
    val muted: Boolean = false,
    val transcript: List<TranscriptEntry> = emptyList(),
    /** What the agent is saying right now (between utt_start and utt_end). */
    val speaking: String? = null,
    val routes: List<AudioRoute> = emptyList(),
    val route: AudioRoute? = null,
    val startedAt: Long = 0,
    val endReason: String? = null,
    val error: String? = null,
) {
    val inCall: Boolean get() = status == CallStatus.CONNECTING || status == CallStatus.ACTIVE
    val live: Boolean get() = status == CallStatus.RINGING || inCall
}

/** German text for the server's end reasons. */
fun endReasonText(reason: String?, agent: Agent): String = when (reason) {
    "user_hung_up" -> "Du hast aufgelegt"
    "assistant_hung_up" -> "${agent.name} hat aufgelegt"
    "declined" -> "Abgelehnt"
    "no_answer", "missed", "timeout" -> "Nicht angenommen"
    "caller_hung_up" -> "${agent.name} hat aufgelegt"
    "connection_lost" -> "Verbindung verloren"
    "orphaned" -> "${agent.name} war nicht mehr erreichbar"
    "admin_hung_up" -> "In der Weboberfläche beendet"
    "server_shutdown", "server_restart" -> "Server wurde beendet"
    "push_failed" -> "Push fehlgeschlagen"
    "call_gone" -> "Anruf ist bereits beendet"
    "unauthorized" -> "Gerät ist nicht mehr gekoppelt"
    "answered_elsewhere" -> "Auf anderem Gerät angenommen"
    else -> "Anruf beendet"
}

/** Shown when a call comes without a reason. */
fun defaultReason(agent: Agent): String = "${agent.name} möchte mit dir sprechen"

/** Only an unanswered ring counts as missed; a cancel because someone else answered or the agent hung up does not. */
fun cancelIsMissed(reason: String): Boolean = reason.isEmpty() || reason == "no_answer" || reason == "timeout"
