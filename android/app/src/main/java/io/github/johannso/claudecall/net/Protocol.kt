package io.github.johannso.claudecall.net

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import java.time.Instant

val ProtocolJson = Json {
    ignoreUnknownKeys = true
    explicitNulls = false
    encodeDefaults = true
}

/**
 * The harness that calls: Claude, Codex, … [id] selects the logo, [name] is shown. Servers that do
 * not send it yet are only used with Claude.
 */
data class Agent(val id: String, val name: String) {
    val initial: String get() = name.trim().ifEmpty { "?" }.let { it.substring(0, it.offsetByCodePoints(0, 1)) }.uppercase()

    companion object {
        /** ID of the echo bot that makes the test calls. */
        const val TEST = "test"
        val Claude = Agent("claude", "Claude")

        fun of(id: String?, name: String?): Agent? = if (name.isNullOrBlank()) null else Agent(id.orEmpty(), name)
    }
}

/** What the agent is doing right now, as reported by the server. */
enum class Phase { SPEAKING, LISTENING, THINKING }

/** Text messages the server sends on the audio WebSocket. */
sealed interface ServerMessage {
    data class Hello(val callId: String, val reason: String, val codec: String, val rate: Int, val agent: Agent? = null) : ServerMessage
    data class State(val phase: Phase) : ServerMessage
    data class UttStart(val text: String) : ServerMessage
    data object UttEnd : ServerMessage
    data class Transcript(val role: String, val text: String, val final: Boolean, val interrupted: Boolean) : ServerMessage
    data object StopPlayback : ServerMessage
    data class Bye(val reason: String) : ServerMessage
    data object Pong : ServerMessage
    data class Unknown(val type: String) : ServerMessage

    companion object {
        /** Parses one text frame. Returns null for frames that are not a JSON object with a "t" field. */
        fun parse(text: String): ServerMessage? {
            val obj = runCatching { ProtocolJson.parseToJsonElement(text).jsonObject }.getOrNull() ?: return null
            val t = obj.str("t") ?: return null
            return when (t) {
                "hello" -> Hello(
                    callId = obj.str("call_id").orEmpty(),
                    reason = obj.str("reason").orEmpty(),
                    codec = obj.str("codec") ?: "opus",
                    rate = obj["rate"]?.jsonPrimitive?.intOrNull ?: 48000,
                    agent = obj.agent(),
                )
                "state" -> when (obj.str("s")) {
                    "speaking" -> State(Phase.SPEAKING)
                    "listening" -> State(Phase.LISTENING)
                    "thinking" -> State(Phase.THINKING)
                    else -> Unknown("state:${obj.str("s")}")
                }
                "utt_start" -> UttStart(obj.str("text").orEmpty())
                "utt_end" -> UttEnd
                "transcript" -> Transcript(
                    role = obj.str("role") ?: "assistant",
                    text = obj.str("text").orEmpty(),
                    final = obj.bool("final") ?: true,
                    interrupted = obj.bool("interrupted") ?: false,
                )
                "stop_playback" -> StopPlayback
                "bye" -> Bye(obj.str("reason").orEmpty())
                "pong" -> Pong
                else -> Unknown(t)
            }
        }
    }
}

/** Text messages the phone sends on the audio WebSocket. */
object ClientMessage {
    fun hello(codec: String) = """{"t":"hello","codec":"$codec"}"""
    fun mute(on: Boolean) = """{"t":"mute","on":$on}"""
    const val HANGUP = """{"t":"hangup"}"""
    const val PING = """{"t":"ping"}"""
}

/** Decrypted UnifiedPush payload. */
sealed interface PushPayload {
    val serverUrl: String?

    data class IncomingCall(
        val callId: String,
        val reason: String,
        val expiresAt: Instant?,
        override val serverUrl: String?,
        val agent: Agent = Agent.Claude,
    ) : PushPayload

    data class CancelCall(val callId: String, val reason: String, override val serverUrl: String?) : PushPayload
    data class Test(override val serverUrl: String?) : PushPayload

    companion object {
        fun parse(bytes: ByteArray): PushPayload? = parse(bytes.decodeToString())

        fun parse(text: String): PushPayload? {
            val obj = runCatching { ProtocolJson.parseToJsonElement(text).jsonObject }.getOrNull() ?: return null
            val server = obj.str("server_url")
            return when (obj.str("type")) {
                "incoming_call" -> {
                    val id = obj.str("call_id")?.takeIf { it.isNotBlank() } ?: return null
                    IncomingCall(
                        id, obj.str("reason").orEmpty(), obj.str("expires_at")?.let(::parseInstant), server,
                        obj.agent() ?: Agent.Claude,
                    )
                }
                "cancel_call" -> {
                    val id = obj.str("call_id")?.takeIf { it.isNotBlank() } ?: return null
                    CancelCall(id, obj.str("reason").orEmpty(), server)
                }
                "test" -> Test(server)
                else -> null
            }
        }

        /** Go's time.Time JSON (RFC 3339 with up to 9 fraction digits). The zero time means "none". */
        fun parseInstant(s: String): Instant? {
            val i = runCatching { Instant.parse(s) }.getOrNull() ?: return null
            return if (i.epochSecond <= -62135596800L) null else i
        }
    }
}

private fun JsonObject.str(key: String): String? = this[key]?.jsonPrimitive?.contentOrNull
private fun JsonObject.agent(): Agent? = Agent.of(str("agent"), str("agent_name"))
private fun JsonObject.bool(key: String): Boolean? = this[key]?.jsonPrimitive?.booleanOrNull

// --- REST DTOs ---

@Serializable
data class RegisterRequest(val code: String, val name: String, val kind: String = "android")

@Serializable
data class RegisterResponse(
    @SerialName("device_id") val deviceId: String,
    @SerialName("device_token") val deviceToken: String,
    val name: String = "",
    @SerialName("vapid_public_key") val vapidPublicKey: String,
    @SerialName("server_url") val serverUrl: String = "",
)

@Serializable
data class PushRegistration(val endpoint: String, val p256dh: String, val auth: String)

@Serializable
data class DeviceInfo(
    val id: String,
    val name: String,
    @SerialName("push_endpoint") val pushEndpoint: String? = null,
    @SerialName("push_status") val pushStatus: String = "none",
    @SerialName("push_last_ok_at") val pushLastOkAt: String? = null,
    @SerialName("push_error") val pushError: String? = null,
)

@Serializable
data class VapidKey(@SerialName("vapid_public_key") val vapidPublicKey: String)

/** A live call as the server sees it (call.Snapshot). */
@Serializable
data class CallSnapshot(
    val id: String,
    val reason: String = "",
    val source: String = "",
    @SerialName("client_name") val clientName: String? = null,
    val status: String,
    val phase: String = "",
    @SerialName("end_reason") val endReason: String? = null,
    val connected: Boolean = false,
    @SerialName("created_at") val createdAt: String? = null,
    @SerialName("agent") val agentId: String? = null,
    @SerialName("agent_name") val agentName: String? = null,
) {
    val agent: Agent get() = Agent.of(agentId, agentName) ?: Agent.Claude
}

@Serializable
data class ActiveCallResponse(val call: CallSnapshot? = null)

@Serializable
data class CallRecord(
    val id: String,
    val source: String = "",
    @SerialName("client_name") val clientName: String? = null,
    val reason: String = "",
    val status: String = "",
    @SerialName("end_reason") val endReason: String? = null,
    @SerialName("created_at") val createdAt: String,
    @SerialName("answered_at") val answeredAt: String? = null,
    @SerialName("ended_at") val endedAt: String? = null,
    @SerialName("agent") val agentId: String? = null,
    @SerialName("agent_name") val agentName: String? = null,
) {
    val agent: Agent
        get() = Agent.of(agentId, agentName) ?: if (source == "test") Agent(Agent.TEST, "Echo-Bot") else Agent.Claude
}

@Serializable
data class CallList(val calls: List<CallRecord> = emptyList(), val total: Int = 0)

@Serializable
data class TranscriptLine(
    val role: String,
    val text: String,
    val interrupted: Boolean = false,
    @SerialName("created_at") val createdAt: String? = null,
)

@Serializable
data class CallDetail(val call: CallRecord, val transcript: List<TranscriptLine>? = null)

@Serializable
data class ErrorBody(val error: String = "")
