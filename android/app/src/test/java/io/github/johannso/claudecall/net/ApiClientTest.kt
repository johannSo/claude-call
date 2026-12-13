package io.github.johannso.claudecall.net

import kotlinx.coroutines.runBlocking
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import okhttp3.OkHttpClient
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import java.io.IOException

class ApiClientTest {
    private val server = MockWebServer()

    @Before fun start() = server.start()

    @After fun stop() = server.close()

    private fun client(token: String? = "ccd_secret") = ApiClient(server.url("/").toString(), token, OkHttpClient())

    @Test
    fun normalizesWhatPeopleType() {
        assertEquals("http://192.168.1.20:8080/", ApiClient.normalizeServerUrl("192.168.1.20:8080").toString())
        assertEquals("http://192.168.1.20:8080/", ApiClient.normalizeServerUrl(" http://192.168.1.20:8080/ ").toString())
        assertEquals("https://call.example.org/", ApiClient.normalizeServerUrl("https://call.example.org").toString())
        assertEquals("http://10.0.2.2:8080/", ApiClient.normalizeServerUrl("http://10.0.2.2:8080/?x=1#y").toString())
        assertNull(ApiClient.normalizeServerUrl(""))
        assertNull(ApiClient.normalizeServerUrl("ftp://x"))
    }

    @Test
    fun registerSendsCodeAndParsesResponse() = runBlocking<Unit> {
        server.enqueue(
            MockResponse.Builder().code(201).body(
                """{"device_id":"d1","device_token":"ccd_abc","name":"Pixel 9","vapid_public_key":"BKey","server_url":"http://10.0.2.2:8080"}""",
            ).build(),
        )
        val r = client(null).register("ABCDEF123456", "Pixel 9")
        assertEquals(RegisterResponse("d1", "ccd_abc", "Pixel 9", "BKey", "http://10.0.2.2:8080"), r)
        val req = server.takeRequest()
        assertEquals("POST", req.method)
        assertEquals("/api/v1/devices/register", req.url.encodedPath)
        assertNull(req.headers["Authorization"])
        assertEquals("""{"code":"ABCDEF123456","name":"Pixel 9","kind":"android"}""", req.body?.utf8())
    }

    @Test
    fun deviceCallsCarryTheToken() = runBlocking<Unit> {
        server.enqueue(MockResponse.Builder().body("""{"call":null}""").build())
        server.enqueue(
            MockResponse.Builder().body(
                """{"call":{"id":"c1","device_id":"d1","device_name":"P","reason":"Hi","source":"mcp","status":"ringing","phase":"","connected":false,"created_at":"2026-12-12T22:00:00Z","answered_at":null}}""",
            ).build(),
        )
        server.enqueue(MockResponse.Builder().body("""{"ok":true}""").build())
        val c = client()
        assertNull(c.activeCall())
        val snap = c.activeCall()!!
        assertEquals("c1", snap.id)
        assertEquals("ringing", snap.status)
        c.accept("c1")
        server.takeRequest().also { assertEquals("Bearer ccd_secret", it.headers["Authorization"]) }
        server.takeRequest()
        server.takeRequest().also {
            assertEquals("POST", it.method)
            assertEquals("/api/v1/devices/me/calls/c1/accept", it.url.encodedPath)
            assertEquals("Bearer ccd_secret", it.headers["Authorization"])
        }
    }

    @Test
    fun pushRegistration() = runBlocking<Unit> {
        server.enqueue(MockResponse.Builder().body("""{"ok":true}""").build())
        client().setPush(PushRegistration("https://ntfy.sh/upXYZ?up=1", "BPub", "authsecret"))
        val req = server.takeRequest()
        assertEquals("PUT", req.method)
        assertEquals("/api/v1/devices/me/push", req.url.encodedPath)
        assertEquals("""{"endpoint":"https://ntfy.sh/upXYZ?up=1","p256dh":"BPub","auth":"authsecret"}""", req.body?.utf8())
    }

    @Test
    fun callListAndTranscript() = runBlocking<Unit> {
        server.enqueue(
            MockResponse.Builder().body(
                """{"calls":[{"id":"c1","device_id":"d","device_name":"P","source":"test","client_name":"Echo-Bot","reason":"Test","status":"ended","end_reason":"user_hung_up","created_at":"2026-12-12T22:00:00Z","answered_at":"2026-12-12T22:00:05Z","ended_at":"2026-12-12T22:01:00Z"}],"total":1}""",
            ).build(),
        )
        server.enqueue(
            MockResponse.Builder().body(
                """{"call":{"id":"c1","source":"test","reason":"Test","status":"ended","created_at":"2026-12-12T22:00:00Z","answered_at":null,"ended_at":null},"transcript":null}""",
            ).build(),
        )
        val list = client().calls()
        assertEquals(1, list.total)
        assertEquals("Echo-Bot", list.calls[0].clientName)
        assertEquals("user_hung_up", list.calls[0].endReason)
        val d = client().call("c1")
        assertNull(d.transcript)
        server.takeRequest().also {
            assertEquals("/api/v1/devices/me/calls", it.url.encodedPath)
            assertEquals("limit=50&offset=0", it.url.encodedQuery)
        }
        assertEquals("/api/v1/devices/me/calls/c1", server.takeRequest().url.encodedPath)
    }

    @Test
    fun serverErrorTextIsKept() = runBlocking<Unit> {
        server.enqueue(MockResponse.Builder().code(401).body("""{"error":"Kopplungscode ungültig oder abgelaufen"}""").build())
        try {
            client(null).register("x", "y")
            fail()
        } catch (e: ApiException) {
            assertEquals(401, e.code)
            assertEquals("Kopplungscode ungültig oder abgelaufen", e.message)
        }
        server.enqueue(MockResponse.Builder().code(502).body("Bad Gateway").build())
        try {
            client().testPush()
            fail()
        } catch (e: ApiException) {
            assertEquals("HTTP 502", e.message)
        }
    }

    @Test
    fun rejectsUnsafeCallIds() = runBlocking<Unit> {
        try {
            client().accept("../../admin")
            fail()
        } catch (e: IllegalArgumentException) {
            assertTrue(server.requestCount == 0)
        }
    }

    @Test
    fun onlyTalksToThePairedServer() {
        val other = MockWebServer().apply { start() }
        try {
            val c = ApiClient(server.url("/").toString(), "t", OkHttpClient())
            // Even a redirect to another host is refused.
            server.enqueue(MockResponse.Builder().code(302).addHeader("Location", other.url("/steal").toString()).build())
            try {
                runBlocking { c.me() }
                fail()
            } catch (e: IOException) {
                assertTrue(e.message!!.contains("nicht der gekoppelte Server"))
            }
            assertEquals(0, other.requestCount)
        } finally {
            other.close()
        }
    }
}
