package io.github.johannso.claudecall.audio

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class UpgradeFailureTest {
    @Test
    fun finalStatusesEndTheCall() {
        assertEquals("unauthorized", upgradeFailureEndReason(401))
        assertEquals("call_gone", upgradeFailureEndReason(404))
        assertEquals("call_gone", upgradeFailureEndReason(410))
        assertEquals("answered_elsewhere", upgradeFailureEndReason(409))
    }

    @Test
    fun otherFailuresReconnect() {
        assertNull(upgradeFailureEndReason(null))
        assertNull(upgradeFailureEndReason(500))
        assertNull(upgradeFailureEndReason(502))
    }
}
