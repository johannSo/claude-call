package io.github.johannso.claudecall.net

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.serializer
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrlOrNull
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import java.io.IOException
import java.util.concurrent.TimeUnit

/** An HTTP error from the server, with its German error text when it sent one. */
class ApiException(val code: Int, message: String) : IOException(message)

/**
 * The device API of one Claude Call server.
 *
 * [baseUrl] is the server the phone is paired with (e.g. http://192.168.1.20:8080). The client refuses
 * to talk to any other host, which is what keeps the app-wide cleartext permission limited to it.
 */
class ApiClient(baseUrl: String, private val token: String?, http: OkHttpClient = sharedHttp) {
    val base: HttpUrl = normalizeServerUrl(baseUrl) ?: throw IllegalArgumentException("Ungültige Serveradresse: $baseUrl")

    private val http: OkHttpClient = http.newBuilder()
        .addNetworkInterceptor { chain ->
            val url = chain.request().url
            if (url.host != base.host || url.port != base.port) {
                throw IOException("Blockiert: ${url.host} ist nicht der gekoppelte Server")
            }
            chain.proceed(chain.request())
        }
        .build()

    suspend fun register(code: String, name: String): RegisterResponse =
        post("api/v1/devices/register", RegisterRequest(code, name))

    suspend fun me(): DeviceInfo = get("api/v1/devices/me")
    suspend fun vapidKey(): VapidKey = get("api/v1/push/vapid-key")
    suspend fun setPush(reg: PushRegistration): Unit = send("PUT", "api/v1/devices/me/push", reg)
    suspend fun unpair(): Unit = send("DELETE", "api/v1/devices/me", null as Unit?)
    suspend fun testPush(): Unit = send("POST", "api/v1/devices/me/test-push", null as Unit?)
    suspend fun testCall(): CallSnapshot = post("api/v1/devices/me/test-call", null as Unit?)
    suspend fun activeCall(): CallSnapshot? = get<ActiveCallResponse>("api/v1/devices/me/calls/active").call
    suspend fun calls(limit: Int = 50, offset: Int = 0): CallList =
        get("api/v1/devices/me/calls?limit=$limit&offset=$offset")

    suspend fun call(id: String): CallDetail = get("api/v1/devices/me/calls/${seg(id)}")
    suspend fun accept(id: String): Unit = send("POST", "api/v1/devices/me/calls/${seg(id)}/accept", null as Unit?)
    suspend fun decline(id: String): Unit = send("POST", "api/v1/devices/me/calls/${seg(id)}/decline", null as Unit?)
    suspend fun hangup(id: String): Unit = send("POST", "api/v1/devices/me/calls/${seg(id)}/hangup", null as Unit?)

    /** Opens the call's audio WebSocket (ws:// or wss:// depending on the server URL). */
    fun openAudio(callId: String, listener: WebSocketListener): WebSocket {
        val url = base.newBuilder().addPathSegments("api/v1/devices/me/calls").addPathSegment(callId)
            .addPathSegment("audio").build()
        val req = Request.Builder().url(url).header("Authorization", "Bearer ${token.orEmpty()}").build()
        return http.newWebSocket(req, listener)
    }

    // --- plumbing ---

    /** Call ids are server-generated hex strings; anything else is rejected rather than escaped. */
    private fun seg(s: String): String = s.also { require(it.matches(Regex("[A-Za-z0-9_-]+"))) { "Ungültige Anruf-ID" } }

    private fun url(path: String): HttpUrl = (base.toString().trimEnd('/') + "/" + path).toHttpUrlOrNull()
        ?: throw IllegalArgumentException(path)

    private suspend inline fun <reified T> get(path: String): T = request("GET", path, null, serializer<T>())

    private suspend inline fun <reified I, reified T> post(path: String, body: I?): T =
        request("POST", path, body?.let { ProtocolJson.encodeToString(serializer<I>(), it) }, serializer<T>())

    private suspend inline fun <reified I> send(method: String, path: String, body: I?) {
        request<Unit>(method, path, body?.let { ProtocolJson.encodeToString(serializer<I>(), it) }, null)
    }

    private suspend fun <T> request(method: String, path: String, json: String?, out: KSerializer<T>?): T =
        withContext(Dispatchers.IO) {
            val body = when {
                json != null -> json.toRequestBody(JSON)
                method == "GET" -> null
                else -> "{}".toRequestBody(JSON)
            }
            val b = Request.Builder().url(url(path)).method(method, body)
            if (token != null) b.header("Authorization", "Bearer $token")
            http.newCall(b.build()).execute().use { resp ->
                val text = resp.body.string()
                if (!resp.isSuccessful) {
                    val msg = runCatching { ProtocolJson.decodeFromString<ErrorBody>(text).error }.getOrNull()
                        ?.takeIf { it.isNotBlank() } ?: "HTTP ${resp.code}"
                    throw ApiException(resp.code, msg)
                }
                @Suppress("UNCHECKED_CAST")
                if (out == null) Unit as T else ProtocolJson.decodeFromString(out, text)
            }
        }

    companion object {
        private val JSON = "application/json".toMediaType()

        val sharedHttp: OkHttpClient by lazy {
            OkHttpClient.Builder()
                .connectTimeout(8, TimeUnit.SECONDS)
                .readTimeout(20, TimeUnit.SECONDS)
                .writeTimeout(10, TimeUnit.SECONDS)
                // The server pings every 10 s too; this catches dead connections from our side.
                .pingInterval(5, TimeUnit.SECONDS)
                .build()
        }

        /**
         * Accepts what people type: "192.168.1.20:8080", "http://host:8080/", "https://call.example.org".
         * Without a scheme we assume http://, because the typical home setup is a bare IP without TLS.
         */
        fun normalizeServerUrl(input: String): HttpUrl? {
            var s = input.trim()
            if (s.isEmpty()) return null
            if (!s.contains("://")) s = "http://$s"
            val u = s.toHttpUrlOrNull() ?: return null
            if (u.host.isBlank()) return null
            return u.newBuilder().query(null).fragment(null).build()
        }
    }
}
