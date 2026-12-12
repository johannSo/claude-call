package io.github.johannso.claudecall.push

import android.content.Context
import android.util.Log
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import io.github.johannso.claudecall.data.SettingsRepository
import io.github.johannso.claudecall.net.ApiClient
import io.github.johannso.claudecall.net.PushRegistration
import io.github.johannso.claudecall.telecom.CallNotifications
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.INSTANCE_DEFAULT
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint

data class Distributor(val packageName: String, val label: String)

/** Picks the UnifiedPush distributor, registers with it and hands the endpoint to our server. */
class PushRegistrar(
    private val context: Context,
    private val settings: SettingsRepository,
    private val notifications: CallNotifications,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    fun distributors(): List<Distributor> {
        val pm = context.packageManager
        return UnifiedPush.getDistributors(context).filter { it != context.packageName }.map { pkg ->
            val label = runCatching {
                pm.getApplicationLabel(pm.getApplicationInfo(pkg, 0)).toString()
            }.getOrDefault(pkg)
            Distributor(pkg, label)
        }
    }

    /** The distributor in use (acknowledged one first), if any. */
    fun current(): String? = UnifiedPush.getAckDistributor(context) ?: UnifiedPush.getSavedDistributor(context)

    fun label(pkg: String?): String? = pkg?.let { p ->
        runCatching { context.packageManager.let { it.getApplicationLabel(it.getApplicationInfo(p, 0)).toString() } }
            .getOrNull() ?: p
    }

    @Suppress("DEPRECATION")
    fun isInstalled(pkg: String): Boolean = runCatching { context.packageManager.getPackageInfo(pkg, 0); true }
        .getOrDefault(false)

    /** Switches to [pkg] and (re-)registers. The endpoint arrives later in [onNewEndpoint]. */
    fun use(pkg: String, vapidKey: String) {
        val previous = current()
        if (previous != null && previous != pkg) UnifiedPush.unregister(context, INSTANCE_DEFAULT)
        UnifiedPush.saveDistributor(context, pkg)
        register(vapidKey)
    }

    /** Re-registers with the saved distributor (on every app start, as UnifiedPush recommends). */
    fun register(vapidKey: String): Boolean {
        if (current() == null) return false
        return try {
            UnifiedPush.register(context, INSTANCE_DEFAULT, "Claude Call", vapidKey.ifBlank { null })
            true
        } catch (e: Exception) {
            Log.w(TAG, "register failed", e)
            scope.launch { settings.setPushError("Registrierung beim Verteiler fehlgeschlagen: ${e.message}") }
            false
        }
    }

    fun unregister() {
        runCatching { UnifiedPush.unregister(context, INSTANCE_DEFAULT) }
    }

    fun onNewEndpoint(endpoint: PushEndpoint) {
        scope.launch {
            val pairing = settings.current().pairing ?: return@launch
            val keys = endpoint.pubKeySet
            if (keys == null) {
                settings.setPushError("Der Verteiler liefert keine Web-Push-Schlüssel (UnifiedPush zu alt?)")
                return@launch
            }
            val fingerprint = "${endpoint.url}|${keys.pubKey}|${keys.auth}".hashCode().toString(16)
            if (settings.current().pushEndpoint == endpoint.url && settings.current().pushFingerprint == fingerprint &&
                settings.current().lastPushReceivedAt > 0
            ) {
                return@launch // unchanged and known to work
            }
            val api = ApiClient(pairing.serverUrl, pairing.token)
            try {
                api.setPush(PushRegistration(endpoint.url, keys.pubKey, keys.auth))
                settings.setPushEndpoint(endpoint.url, fingerprint)
                Log.i(TAG, "endpoint registered with server")
            } catch (e: Exception) {
                Log.w(TAG, "could not send endpoint to server", e)
                settings.setPushError("Endpunkt konnte nicht an den Server gesendet werden: ${e.message}")
                return@launch
            }
            // The distributor may still be subscribing to its new topic (ntfy.sh then answers 507):
            // try a few times before reporting a problem.
            for (wait in longArrayOf(0, 3_000, 6_000, 12_000, 20_000)) {
                delay(wait)
                if (sendTestPush(api, reportError = false).isSuccess) return@launch
            }
            sendTestPush(api)
        }
    }

    /** Asks the server for a test push; [onTestPush] marks success when it arrives. */
    suspend fun sendTestPush(api: ApiClient? = null, reportError: Boolean = true): Result<Unit> {
        val client = api ?: settings.current().pairing?.let { ApiClient(it.serverUrl, it.token) }
            ?: return Result.failure(IllegalStateException("Nicht gekoppelt"))
        return runCatching { client.testPush() }.onFailure {
            if (reportError) settings.setPushError(explainPushError(it.message.orEmpty(), label(current())))
        }
    }

    /** Any push that got through proves the path works, not only test pushes. */
    fun onPushArrived() {
        scope.launch { settings.markPushReceived() }
    }

    fun onTestPush() {
        scope.launch { settings.markPushReceived() }
        val visible = ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
        if (!visible) notifications.showStatus("Test-Push angekommen", "Claude Call kann dich erreichen.")
    }

    fun onFailed(reason: FailedReason) {
        val text = when (reason) {
            FailedReason.NETWORK -> "Verteiler hat kein Netz"
            FailedReason.ACTION_REQUIRED -> "Der Verteiler braucht deine Aufmerksamkeit (App öffnen)"
            FailedReason.VAPID_REQUIRED -> "Der Verteiler verlangt einen VAPID-Schlüssel"
            else -> "Registrierung beim Verteiler fehlgeschlagen ($reason)"
        }
        scope.launch { settings.setPushError(text) }
    }

    fun onUnregistered() {
        scope.launch {
            settings.setPushEndpoint(null, null)
            settings.setPushError("Der Verteiler hat die Registrierung beendet")
        }
    }

    companion object {
        private const val TAG = "PushRegistrar"

        /** Turns the server's relay of the push service's answer into advice. */
        fun explainPushError(msg: String, distributor: String?): String {
            val d = distributor ?: "Der Verteiler"
            return when {
                "without previously active subscriber" in msg || "50701" in msg ->
                    "$d ist noch nicht mit seinem Server verbunden. Öffne $d einmal, prüfe, dass es im Hintergrund laufen darf, und tippe dann auf Test-Push."
                "404" in msg || "410" in msg || "Gone" in msg ->
                    "Der Push-Endpunkt existiert nicht mehr. Wähle den Verteiler unter Einstellungen neu."
                "429" in msg -> "Der Push-Dienst drosselt gerade (zu viele Nachrichten). Später noch einmal versuchen."
                else -> "Test-Push fehlgeschlagen: $msg"
            }
        }
    }
}
