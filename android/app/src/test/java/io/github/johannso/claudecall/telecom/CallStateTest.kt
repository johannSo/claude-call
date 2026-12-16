package io.github.johannso.claudecall.telecom

import io.github.johannso.claudecall.net.Agent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CallStateTest {
    @Test
    fun cancelIsMissedOnlyForTimeouts() {
        assertTrue(cancelIsMissed("timeout"))
        assertTrue(cancelIsMissed("no_answer"))
        assertTrue(cancelIsMissed(""))
        assertFalse(cancelIsMissed("answered_elsewhere"))
        assertFalse(cancelIsMissed("declined"))
        assertFalse(cancelIsMissed("caller_hung_up"))
    }

    @Test
    fun endReasonTexts() {
        assertEquals("Auf anderem Gerät angenommen", endReasonText("answered_elsewhere", Agent.Claude))
        assertEquals("Claude hat aufgelegt", endReasonText("caller_hung_up", Agent.Claude))
        assertEquals("Codex hat aufgelegt", endReasonText("assistant_hung_up", Agent("codex", "Codex")))
        assertEquals("Gemini war nicht mehr erreichbar", endReasonText("orphaned", Agent("gemini", "Gemini")))
        assertEquals("Nicht angenommen", endReasonText("timeout", Agent.Claude))
    }
}
