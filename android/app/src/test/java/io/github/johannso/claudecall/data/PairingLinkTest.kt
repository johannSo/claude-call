package io.github.johannso.claudecall.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PairingLinkTest {
    @Test
    fun parsesWebUiQrCode() {
        // What the web UI renders: url is query-escaped.
        assertEquals(
            PairingLink("http://192.168.1.20:8080", "AbC123xyz-_9"),
            PairingLink.parse("claudecall://pair?url=http%3A%2F%2F192.168.1.20%3A8080&code=AbC123xyz-_9"),
        )
    }

    @Test
    fun acceptsUnescapedUrlAndOtherOrder() {
        assertEquals(
            PairingLink("https://call.example.org", "X"),
            PairingLink.parse("claudecall://pair?code=X&url=https://call.example.org"),
        )
    }

    @Test
    fun rejectsOtherCodes() {
        assertNull(PairingLink.parse("https://example.org/?url=a&code=b"))
        assertNull(PairingLink.parse("claudecall://other?url=a&code=b"))
        assertNull(PairingLink.parse("claudecall://pair?url=http%3A%2F%2Fx"))
        assertNull(PairingLink.parse("claudecall://pair?code=abc"))
        assertNull(PairingLink.parse("claudecall://pair"))
        assertNull(PairingLink.parse("not a uri at all ::"))
    }
}
