package io.github.johannso.claudecall.push

import android.util.Log
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.net.PushPayload
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage

/** Receives UnifiedPush events from the distributor (ntfy & co.), already decrypted by the connector. */
class PushServiceImpl : PushService() {
    private val graph get() = App.graph(this)

    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        Log.i(TAG, "new endpoint ${endpoint.url} (temporary=${endpoint.temporary})")
        graph.push.onNewEndpoint(endpoint)
    }

    override fun onMessage(message: PushMessage, instance: String) {
        if (!message.decrypted) {
            Log.w(TAG, "dropping push that could not be decrypted (${message.content.size} bytes)")
            return
        }
        val payload = PushPayload.parse(message.content)
        Log.i(TAG, "push: $payload")
        when (payload) {
            null -> Log.w(TAG, "unknown push: ${message.content.decodeToString().take(200)}")
            is PushPayload.Test -> graph.push.onTestPush()
            else -> {
                graph.push.onPushArrived()
                graph.calls.onPush(payload)
            }
        }
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) {
        Log.w(TAG, "registration failed: $reason")
        graph.push.onFailed(reason)
    }

    override fun onUnregistered(instance: String) {
        Log.w(TAG, "unregistered by distributor")
        graph.push.onUnregistered()
    }

    private companion object {
        const val TAG = "Push"
    }
}
