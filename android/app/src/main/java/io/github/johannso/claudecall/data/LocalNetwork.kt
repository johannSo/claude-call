package io.github.johannso.claudecall.data

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.content.ContextCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.URI

/**
 * Android 17 blocks connections into the local network unless the app holds ACCESS_LOCAL_NETWORK.
 * The block is silent: packets never leave the phone and the connection simply times out.
 */
object LocalNetwork {
    const val PERMISSION = Manifest.permission.ACCESS_LOCAL_NETWORK

    /** First Android version that enforces the permission for apps targeting it. */
    private const val ENFORCED_FROM = 37

    fun granted(context: Context): Boolean =
        Build.VERSION.SDK_INT < ENFORCED_FROM ||
            ContextCompat.checkSelfPermission(context, PERMISSION) == PackageManager.PERMISSION_GRANTED

    /** Quick check without DNS: IP literals in private ranges and typical home network names. */
    fun looksLocal(serverUrl: String?): Boolean {
        val host = hostOf(serverUrl) ?: return false
        literal(host)?.let { return isLocal(it) }
        val h = host.lowercase().trimEnd('.')
        return '.' !in h || LOCAL_SUFFIXES.any { h.endsWith(it) }
    }

    /** Like [looksLocal], but also resolves host names (a DNS name may point into the home network). */
    suspend fun isLocalServer(serverUrl: String?): Boolean {
        if (looksLocal(serverUrl)) return true
        val host = hostOf(serverUrl) ?: return false
        return withContext(Dispatchers.IO) {
            runCatching { InetAddress.getAllByName(host).any(::isLocal) }.getOrDefault(false)
        }
    }

    /** True if the permission is missing and the server needs it. */
    suspend fun missingFor(context: Context, serverUrl: String?): Boolean =
        !granted(context) && isLocalServer(serverUrl)

    fun isLocal(a: InetAddress): Boolean = when (a) {
        is Inet4Address -> a.isSiteLocalAddress || a.isLinkLocalAddress
        is Inet6Address -> a.isLinkLocalAddress || a.isSiteLocalAddress ||
            (a.address[0].toInt() and 0xfe) == 0xfc // fc00::/7, unique local
        else -> false
    }

    private fun hostOf(serverUrl: String?): String? {
        val s = serverUrl?.trim().orEmpty()
        if (s.isEmpty()) return null
        val withScheme = if ("://" in s) s else "http://$s"
        return runCatching { URI(withScheme).host }.getOrNull()?.removeSurrounding("[", "]")?.ifBlank { null }
    }

    /** Parses only numeric addresses, never touches DNS. */
    private fun literal(host: String): InetAddress? {
        val numeric = IPV4.matches(host) || (':' in host && host.all { it.isLetterOrDigit() || it == ':' || it == '.' || it == '%' })
        return if (numeric) runCatching { InetAddress.getByName(host) }.getOrNull() else null
    }

    private val IPV4 = Regex("""^\d{1,3}(\.\d{1,3}){3}$""")
    private val LOCAL_SUFFIXES = listOf(".local", ".lan", ".home", ".internal", ".home.arpa", ".fritz.box", ".localdomain")
}
