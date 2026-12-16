package io.github.johannso.claudecall.telecom

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.RingtoneManager
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import androidx.core.graphics.drawable.IconCompat
import io.github.johannso.claudecall.R
import io.github.johannso.claudecall.net.Agent
import io.github.johannso.claudecall.ui.CallActivity
import io.github.johannso.claudecall.ui.MainActivity
import io.github.johannso.claudecall.ui.agentBitmap

/** Notification channels and the call notifications (CallStyle, full screen). */
class CallNotifications(private val context: Context) {
    private val nm = context.getSystemService(NotificationManager::class.java)

    private fun mark(agent: Agent) =
        agentBitmap(context, agent, context.resources.getDimensionPixelSize(android.R.dimen.notification_large_icon_width))

    private fun person(agent: Agent) = Person.Builder().setName(agent.name).setImportant(true)
        .setIcon(IconCompat.createWithBitmap(mark(agent))).build()

    /** Creates the channels. The ringing channel carries the ringtone, so it is recreated when that changes. */
    fun ensureChannels(ringtone: String) {
        nm.createNotificationChannel(
            NotificationChannel(CH_ONGOING, "Laufender Anruf", NotificationManager.IMPORTANCE_DEFAULT).apply {
                setSound(null, null)
                enableVibration(false)
                setShowBadge(false)
            },
        )
        nm.createNotificationChannel(
            NotificationChannel(CH_MISSED, "Verpasste Anrufe", NotificationManager.IMPORTANCE_DEFAULT),
        )
        nm.createNotificationChannel(
            NotificationChannel(CH_STATUS, "Status und Tests", NotificationManager.IMPORTANCE_LOW),
        )
        val id = incomingChannelId(ringtone)
        nm.notificationChannels.filter { it.id.startsWith(CH_INCOMING_PREFIX) && it.id != id }
            .forEach { nm.deleteNotificationChannel(it.id) }
        if (nm.getNotificationChannel(id) == null) {
            nm.createNotificationChannel(
                NotificationChannel(id, "Eingehende Anrufe", NotificationManager.IMPORTANCE_HIGH).apply {
                    description = "Klingelt, wenn Claude anruft"
                    val attrs = AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_NOTIFICATION_RINGTONE)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                        .build()
                    setSound(ringtoneUri(ringtone), attrs)
                    enableVibration(true)
                    vibrationPattern = longArrayOf(0, 800, 600, 800, 600)
                    lockscreenVisibility = Notification.VISIBILITY_PUBLIC
                    setBypassDnd(false)
                },
            )
        }
    }

    private fun ringtoneUri(setting: String): Uri? = when (setting) {
        "silent" -> null
        "" -> RingtoneManager.getActualDefaultRingtoneUri(context, RingtoneManager.TYPE_RINGTONE)
            ?: RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
        else -> Uri.parse(setting)
    }

    private fun incomingChannelId(ringtone: String) =
        CH_INCOMING_PREFIX + Integer.toHexString(ringtone.hashCode())

    fun incoming(callId: String, reason: String, agent: Agent, expiresAt: Long, ringtone: String): Notification {
        val fullScreen = PendingIntent.getActivity(
            context, 1, CallActivity.intent(context, callId, reason, agent, expiresAt, answer = false),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val answer = PendingIntent.getActivity(
            context, 2, CallActivity.intent(context, callId, reason, agent, expiresAt, answer = true),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val decline = CallActionReceiver.pending(context, CallActionReceiver.ACTION_DECLINE, callId)
        val b = NotificationCompat.Builder(context, incomingChannelId(ringtone))
            .setSmallIcon(R.drawable.ic_stat_call)
            .setContentTitle("${agent.name} ruft an")
            .setContentText(reason.ifBlank { defaultReason(agent) })
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_MAX)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setOngoing(true)
            .setAutoCancel(false)
            .setContentIntent(fullScreen)
            .setFullScreenIntent(fullScreen, true)
            .setStyle(NotificationCompat.CallStyle.forIncomingCall(person(agent), decline, answer))
        val left = expiresAt - System.currentTimeMillis()
        if (expiresAt > 0 && left > 0) b.setTimeoutAfter(left + 2_000)
        return b.build().apply { flags = flags or Notification.FLAG_INSISTENT }
    }

    fun ongoing(callId: String, reason: String, agent: Agent, startedAt: Long): Notification {
        val open = PendingIntent.getActivity(
            context, 3, CallActivity.intent(context, callId, reason, agent, 0, answer = false),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val hangup = CallActionReceiver.pending(context, CallActionReceiver.ACTION_HANGUP, callId)
        val b = NotificationCompat.Builder(context, CH_ONGOING)
            .setSmallIcon(R.drawable.ic_stat_call)
            .setContentTitle("Gespräch mit ${agent.name}")
            .setContentText(reason)
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(open)
            .setStyle(NotificationCompat.CallStyle.forOngoingCall(person(agent), hangup))
        if (startedAt > 0) b.setWhen(startedAt).setUsesChronometer(true).setShowWhen(true)
        return b.build()
    }

    /** Minimal notification to satisfy startForeground() while a service is about to stop. */
    fun ending(): Notification = NotificationCompat.Builder(context, CH_ONGOING)
        .setSmallIcon(R.drawable.ic_stat_call)
        .setContentTitle("Anruf beendet")
        .setCategory(NotificationCompat.CATEGORY_CALL)
        .build()

    fun showIncoming(n: Notification) = nm.notify(ID_INCOMING, n)
    fun cancelIncoming() = nm.cancel(ID_INCOMING)
    fun cancelOngoing() = nm.cancel(ID_ONGOING)

    fun showMissed(reason: String, agent: Agent) {
        val open = PendingIntent.getActivity(
            context, 4, Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE,
        )
        nm.notify(
            ID_MISSED,
            NotificationCompat.Builder(context, CH_MISSED)
                .setSmallIcon(R.drawable.ic_stat_call)
                .setLargeIcon(mark(agent))
                .setContentTitle("Verpasster Anruf von ${agent.name}")
                .setContentText(reason.ifBlank { "${agent.name} wollte dich sprechen" })
                .setCategory(NotificationCompat.CATEGORY_MISSED_CALL)
                .setContentIntent(open)
                .setAutoCancel(true)
                .build(),
        )
    }

    fun showStatus(title: String, text: String) {
        nm.notify(
            ID_STATUS,
            NotificationCompat.Builder(context, CH_STATUS)
                .setSmallIcon(R.drawable.ic_stat_call)
                .setContentTitle(title)
                .setContentText(text)
                .setAutoCancel(true)
                .setTimeoutAfter(60_000)
                .build(),
        )
    }

    /** Android 14+: full-screen intents need a special permission the user can revoke. */
    fun canUseFullScreenIntent(): Boolean =
        Build.VERSION.SDK_INT < 34 || nm.canUseFullScreenIntent()

    fun notificationsEnabled(): Boolean = nm.areNotificationsEnabled()

    companion object {
        const val CH_INCOMING_PREFIX = "incoming_"
        const val CH_ONGOING = "ongoing"
        const val CH_MISSED = "missed"
        const val CH_STATUS = "status"
        const val ID_INCOMING = 10
        const val ID_ONGOING = 11
        const val ID_MISSED = 12
        const val ID_STATUS = 13
    }
}
