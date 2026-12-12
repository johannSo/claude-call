package io.github.johannso.claudecall.data

import android.content.Context
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.longPreferencesKey
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map

private val Context.store by preferencesDataStore("claude_call")

/** Everything the app remembers about its pairing. */
data class Pairing(
    val serverUrl: String,
    val deviceId: String,
    val deviceName: String,
    val token: String,
    val vapidKey: String,
)

data class AppSettings(
    val pairing: Pairing?,
    /** Endpoint we last sent to the server (null = none yet). */
    val pushEndpoint: String?,
    /** Hash of endpoint + keys, to skip re-sending an unchanged registration. */
    val pushFingerprint: String?,
    /** Last time a test push from our server actually arrived on this phone. */
    val lastPushReceivedAt: Long,
    /** Ringtone URI; empty = system default ringtone, "silent" = vibrate only. */
    val ringtone: String,
    val pushError: String?,
)

class SettingsRepository(private val context: Context) {
    private object K {
        val server = stringPreferencesKey("server_url")
        val deviceId = stringPreferencesKey("device_id")
        val deviceName = stringPreferencesKey("device_name")
        val token = stringPreferencesKey("device_token_enc")
        val vapid = stringPreferencesKey("vapid_key")
        val endpoint = stringPreferencesKey("push_endpoint")
        val fingerprint = stringPreferencesKey("push_fingerprint")
        val pushAt = longPreferencesKey("push_received_at")
        val ringtone = stringPreferencesKey("ringtone")
        val pushError = stringPreferencesKey("push_error")
    }

    val settings: Flow<AppSettings> = context.store.data.map(::read)

    suspend fun current(): AppSettings = settings.first()

    private fun read(p: Preferences): AppSettings {
        val token = p[K.token]?.let(TokenCipher::decrypt)
        val pairing = if (p[K.server] != null && p[K.deviceId] != null && token != null) {
            Pairing(p[K.server]!!, p[K.deviceId]!!, p[K.deviceName].orEmpty(), token, p[K.vapid].orEmpty())
        } else null
        return AppSettings(pairing, p[K.endpoint], p[K.fingerprint], p[K.pushAt] ?: 0L, p[K.ringtone].orEmpty(), p[K.pushError])
    }

    suspend fun savePairing(pairing: Pairing) {
        val enc = TokenCipher.encrypt(pairing.token)
        context.store.edit {
            it[K.server] = pairing.serverUrl
            it[K.deviceId] = pairing.deviceId
            it[K.deviceName] = pairing.deviceName
            it[K.token] = enc
            it[K.vapid] = pairing.vapidKey
            it.remove(K.endpoint)
            it.remove(K.fingerprint)
            it.remove(K.pushAt)
            it.remove(K.pushError)
        }
    }

    suspend fun setServerUrl(url: String) = context.store.edit { it[K.server] = url }
    suspend fun setVapidKey(key: String) = context.store.edit { it[K.vapid] = key }

    suspend fun setPushEndpoint(endpoint: String?, fingerprint: String?) = context.store.edit {
        if (endpoint == null) it.remove(K.endpoint) else it[K.endpoint] = endpoint
        if (fingerprint == null) it.remove(K.fingerprint) else it[K.fingerprint] = fingerprint
        it.remove(K.pushError)
    }

    suspend fun setPushError(msg: String?) = context.store.edit {
        if (msg == null) it.remove(K.pushError) else it[K.pushError] = msg
    }

    suspend fun markPushReceived() = context.store.edit {
        it[K.pushAt] = System.currentTimeMillis()
        it.remove(K.pushError)
    }
    suspend fun setRingtone(uri: String) = context.store.edit { it[K.ringtone] = uri }

    suspend fun clearPairing() {
        context.store.edit {
            listOf(K.server, K.deviceId, K.deviceName, K.token, K.vapid, K.endpoint, K.fingerprint, K.pushAt, K.pushError)
                .forEach { k -> it.remove(k) }
        }
        TokenCipher.deleteKey()
    }
}
