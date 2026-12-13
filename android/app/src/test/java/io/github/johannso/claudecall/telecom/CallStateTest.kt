package io.github.johannso.claudecall.telecom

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
        assertEquals("Auf anderem Gerät angenommen", endReasonText("answered_elsewhere"))
        assertEquals("Claude hat aufgelegt", endReasonText("caller_hung_up"))
        assertEquals("Nicht angenommen", endReasonText("timeout"))
    }
}
