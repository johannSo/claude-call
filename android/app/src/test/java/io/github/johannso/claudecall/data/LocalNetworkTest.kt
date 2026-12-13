package io.github.johannso.claudecall.data

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class LocalNetworkTest {
    @Test
    fun privateIpv4IsLocal() {
        assertTrue(LocalNetwork.looksLocal("http://192.168.2.114:8080"))
        assertTrue(LocalNetwork.looksLocal("10.0.0.5"))
        assertTrue(LocalNetwork.looksLocal("http://172.20.1.1"))
        assertTrue(LocalNetwork.looksLocal("http://169.254.10.10:8080"))
    }

    @Test
    fun publicIpv4IsNotLocal() {
        assertFalse(LocalNetwork.looksLocal("http://8.8.8.8:8080"))
        assertFalse(LocalNetwork.looksLocal("http://172.32.0.1"))
    }

    @Test
    fun ipv6() {
        assertTrue(LocalNetwork.looksLocal("http://[fd12:3456::1]:8080"))
        assertTrue(LocalNetwork.looksLocal("http://[fe80::1]:8080"))
        assertFalse(LocalNetwork.looksLocal("http://[2001:db8::1]:8080"))
    }

    @Test
    fun homeNetworkNames() {
        assertTrue(LocalNetwork.looksLocal("http://nas:8080"))
        assertTrue(LocalNetwork.looksLocal("http://claude.local:8080"))
        assertTrue(LocalNetwork.looksLocal("http://server.fritz.box"))
        assertTrue(LocalNetwork.looksLocal("http://pi.home.arpa"))
    }

    @Test
    fun publicNamesAreNotLocalWithoutDns() {
        assertFalse(LocalNetwork.looksLocal("https://call.example.com"))
        assertFalse(LocalNetwork.looksLocal(null))
        assertFalse(LocalNetwork.looksLocal(""))
    }
}
