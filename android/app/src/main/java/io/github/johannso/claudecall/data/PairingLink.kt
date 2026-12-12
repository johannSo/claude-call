package io.github.johannso.claudecall.data

import java.net.URI
import java.net.URLDecoder

/** Contents of the pairing QR code: claudecall://pair?url=<PUBLIC_URL>&code=<code>. */
data class PairingLink(val serverUrl: String, val code: String) {
    companion object {
        fun parse(text: String): PairingLink? {
            val uri = runCatching { URI(text.trim()) }.getOrNull() ?: return null
            if (!uri.scheme.equals("claudecall", ignoreCase = true) || !uri.host.equals("pair", ignoreCase = true)) return null
            val params = (uri.rawQuery ?: return null).split('&').mapNotNull { part ->
                val i = part.indexOf('=')
                if (i <= 0) null else part.substring(0, i) to URLDecoder.decode(part.substring(i + 1), Charsets.UTF_8)
            }.toMap()
            val url = params["url"]?.trim()?.takeIf { it.isNotEmpty() } ?: return null
            val code = params["code"]?.trim()?.takeIf { it.isNotEmpty() } ?: return null
            return PairingLink(url, code)
        }
    }
}
