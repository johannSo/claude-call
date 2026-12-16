package io.github.johannso.claudecall.net

import io.github.johannso.claudecall.ui.agentLogo
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class AgentTest {
    private fun record(json: String) = ProtocolJson.decodeFromString<CallRecord>(json).agent

    @Test
    fun callRecords() {
        assertEquals(Agent("codex", "Codex"), record("""{"id":"a","created_at":"","source":"mcp","client_name":"CI","agent":"codex","agent_name":"Codex"}"""))
        assertEquals(Agent.Claude, record("""{"id":"a","created_at":"","source":"mcp","client_name":"CI"}"""))
        assertEquals(Agent.TEST, record("""{"id":"a","created_at":"","source":"test"}""").id)
    }

    @Test
    fun initials() {
        assertEquals("W", Agent("other", "werkbank").initial)
        assertEquals("?", Agent("other", " ").initial)
        assertEquals("\uD83E\uDD16", Agent("other", "\uD83E\uDD16 Bot").initial)
    }

    @Test
    fun logos() {
        assertNotNull(agentLogo("claude"))
        assertNotNull(agentLogo("codex"))
        assertNull(agentLogo("other"))
        assertNull(agentLogo("from-a-newer-server"))
    }
}
