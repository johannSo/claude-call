package io.github.johannso.claudecall.net

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.Instant

class PushPayloadTest {
    @Test
    fun incomingCallAsSentByGo() {
        // Exactly what push.Message marshals to (time.Time with nanoseconds).
        val json = """{"type":"incoming_call","call_id":"q3Zk8mP1xY2a","reason":"Deploy ist durch","expires_at":"2026-12-12T22:41:07.123456789Z","server_url":"http://192.168.1.20:8080"}"""
        val p = PushPayload.parse(json.toByteArray())
        assertEquals(
            PushPayload.IncomingCall("q3Zk8mP1xY2a", "Deploy ist durch", Instant.parse("2026-12-12T22:41:07.123456789Z"), "http://192.168.1.20:8080"),
            p,
        )
    }

    @Test
    fun incomingCallNamesTheAgent() {
        val p = PushPayload.parse("""{"type":"incoming_call","call_id":"a","agent":"codex","agent_name":"Codex"}""") as PushPayload.IncomingCall
        assertEquals(Agent("codex", "Codex"), p.agent)
        // Servers that do not send it only know Claude.
        assertEquals(Agent.Claude, (PushPayload.parse("""{"type":"incoming_call","call_id":"a"}""") as PushPayload.IncomingCall).agent)
    }

    @Test
    fun cancelCall() {
        val p = PushPayload.parse("""{"type":"cancel_call","call_id":"abc","reason":"no_answer","expires_at":"0001-01-01T00:00:00Z","server_url":"http://x"}""")
        assertEquals(PushPayload.CancelCall("abc", "no_answer", "http://x"), p)
    }

    @Test
    fun testPush() {
        assertEquals(PushPayload.Test("http://x"), PushPayload.parse("""{"type":"test","expires_at":"0001-01-01T00:00:00Z","server_url":"http://x"}"""))
    }

    @Test
    fun goZeroTimeMeansNone() {
        assertNull(PushPayload.parseInstant("0001-01-01T00:00:00Z"))
        val p = PushPayload.parse("""{"type":"incoming_call","call_id":"a","expires_at":"0001-01-01T00:00:00Z"}""")
        assertTrue(p is PushPayload.IncomingCall && p.expiresAt == null)
    }

    @Test
    fun timezoneOffsets() {
        assertEquals(Instant.parse("2026-12-12T21:00:00Z"), PushPayload.parseInstant("2026-12-12T22:00:00+01:00"))
    }

    @Test
    fun rejectsIncompleteOrForeign() {
        assertNull(PushPayload.parse("""{"type":"incoming_call"}"""))
        assertNull(PushPayload.parse("""{"type":"incoming_call","call_id":""}"""))
        assertNull(PushPayload.parse("""{"type":"cancel_call"}"""))
        assertNull(PushPayload.parse("""{"type":"something_else","call_id":"a"}"""))
        assertNull(PushPayload.parse("hello"))
        assertNull(PushPayload.parse(byteArrayOf(0x01, 0x7f, -1)))
    }
}

class PushErrorTextTest {
    @Test
    fun ntfyWithoutSubscriber() {
        val msg = """push: 507 Insufficient Storage: {"code":50701,"http":507,"error":"cannot publish to UnifiedPush topic without previously active subscriber"}"""
        val t = io.github.johannso.claudecall.push.PushRegistrar.explainPushError(msg, "ntfy")
        assertTrue(t, t.startsWith("ntfy ist noch nicht mit seinem Server verbunden"))
    }

    @Test
    fun gone() {
        assertTrue(io.github.johannso.claudecall.push.PushRegistrar.explainPushError("UnifiedPush-Endpunkt existiert nicht mehr (410 Gone)", null).contains("existiert nicht mehr"))
    }
}
