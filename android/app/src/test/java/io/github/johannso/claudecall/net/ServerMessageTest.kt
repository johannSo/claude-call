package io.github.johannso.claudecall.net

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ServerMessageTest {
    @Test
    fun hello() {
        val m = ServerMessage.parse("""{"t":"hello","call_id":"abc","reason":"Build ist fertig","codec":"opus","rate":48000}""")
        assertEquals(ServerMessage.Hello("abc", "Build ist fertig", "opus", 48000), m)
    }

    @Test
    fun helloNamesTheAgent() {
        val m = ServerMessage.parse("""{"t":"hello","call_id":"abc","agent":"codex","agent_name":"Codex"}""") as ServerMessage.Hello
        assertEquals(Agent("codex", "Codex"), m.agent)
    }

    @Test
    fun helloDefaults() {
        assertEquals(ServerMessage.Hello("", "", "opus", 48000), ServerMessage.parse("""{"t":"hello"}"""))
    }

    @Test
    fun states() {
        assertEquals(ServerMessage.State(Phase.SPEAKING), ServerMessage.parse("""{"t":"state","s":"speaking"}"""))
        assertEquals(ServerMessage.State(Phase.LISTENING), ServerMessage.parse("""{"t":"state","s":"listening"}"""))
        assertEquals(ServerMessage.State(Phase.THINKING), ServerMessage.parse("""{"t":"state","s":"thinking"}"""))
        assertEquals(ServerMessage.Unknown("state:dancing"), ServerMessage.parse("""{"t":"state","s":"dancing"}"""))
    }

    @Test
    fun utterances() {
        assertEquals(ServerMessage.UttStart("Hallo, hier ist Claude."), ServerMessage.parse("""{"t":"utt_start","text":"Hallo, hier ist Claude."}"""))
        assertEquals(ServerMessage.UttEnd, ServerMessage.parse("""{"t":"utt_end"}"""))
    }

    @Test
    fun transcript() {
        assertEquals(
            ServerMessage.Transcript("user", "Mach weiter", final = true, interrupted = false),
            ServerMessage.parse("""{"t":"transcript","role":"user","text":"Mach weiter","final":true,"interrupted":false}"""),
        )
        assertEquals(
            ServerMessage.Transcript("assistant", "Ich habe die Tests …", final = true, interrupted = true),
            ServerMessage.parse("""{"t":"transcript","role":"assistant","text":"Ich habe die Tests …","final":true,"interrupted":true}"""),
        )
    }

    @Test
    fun controlMessages() {
        assertEquals(ServerMessage.StopPlayback, ServerMessage.parse("""{"t":"stop_playback"}"""))
        assertEquals(ServerMessage.Bye("assistant_hung_up"), ServerMessage.parse("""{"t":"bye","reason":"assistant_hung_up"}"""))
        assertEquals(ServerMessage.Pong, ServerMessage.parse("""{"t":"pong"}"""))
    }

    @Test
    fun unknownFieldsAndTypes() {
        assertEquals(ServerMessage.Pong, ServerMessage.parse("""{"t":"pong","extra":{"x":1}}"""))
        assertEquals(ServerMessage.Unknown("playback_ack"), ServerMessage.parse("""{"t":"playback_ack"}"""))
    }

    @Test
    fun garbage() {
        assertNull(ServerMessage.parse(""))
        assertNull(ServerMessage.parse("not json"))
        assertNull(ServerMessage.parse("[1,2]"))
        assertNull(ServerMessage.parse("""{"type":"state"}"""))
        assertNull(ServerMessage.parse("""{"t":null}"""))
    }

    @Test
    fun clientMessages() {
        assertEquals("""{"t":"hello","codec":"opus"}""", ClientMessage.hello("opus"))
        assertEquals("""{"t":"mute","on":true}""", ClientMessage.mute(true))
        assertEquals("""{"t":"mute","on":false}""", ClientMessage.mute(false))
        assertEquals("""{"t":"hangup"}""", ClientMessage.HANGUP)
        assertEquals("""{"t":"ping"}""", ClientMessage.PING)
    }
}
