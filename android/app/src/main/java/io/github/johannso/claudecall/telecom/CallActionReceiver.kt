package io.github.johannso.claudecall.telecom

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import io.github.johannso.claudecall.App

/** "Ablehnen" and "Auflegen" from the notification. ("Annehmen" opens the call screen instead.) */
class CallActionReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val callId = intent.getStringExtra(EXTRA_CALL_ID) ?: return
        val controller = App.graph(context).calls
        when (intent.action) {
            ACTION_DECLINE -> controller.decline(callId)
            ACTION_HANGUP -> controller.hangup(callId)
        }
    }

    companion object {
        const val ACTION_DECLINE = "io.github.johannso.claudecall.DECLINE"
        const val ACTION_HANGUP = "io.github.johannso.claudecall.HANGUP"
        private const val EXTRA_CALL_ID = "call_id"

        fun pending(context: Context, action: String, callId: String): PendingIntent = PendingIntent.getBroadcast(
            context, action.hashCode(),
            Intent(context, CallActionReceiver::class.java).setAction(action).putExtra(EXTRA_CALL_ID, callId),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }
}
