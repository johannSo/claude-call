package io.github.johannso.claudecall.ui

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CheckCircle
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.data.AppSettings
import io.github.johannso.claudecall.data.LocalNetwork
import io.github.johannso.claudecall.push.Distributor

const val NTFY_PACKAGE = "io.heckel.ntfy"
const val NTFY_FDROID = "https://f-droid.org/packages/io.heckel.ntfy/"

/** Snapshot of everything outside the app that decides whether calls can reach you. */
data class SetupState(
    val notifications: Boolean,
    val microphone: Boolean,
    val localNetwork: Boolean,
    val fullScreen: Boolean,
    val appBatteryFree: Boolean,
    val distributor: String?,
    val distributorLabel: String?,
    val distributorBatteryFree: Boolean,
    val distributors: List<Distributor>,
)

fun Context.granted(permission: String) =
    ContextCompat.checkSelfPermission(this, permission) == PackageManager.PERMISSION_GRANTED

fun readSetup(context: Context): SetupState {
    val graph = App.graph(context)
    val pm = context.getSystemService(PowerManager::class.java)
    val dist = graph.push.current()
    return SetupState(
        notifications = graph.notifications.notificationsEnabled() &&
            (Build.VERSION.SDK_INT < 33 || context.granted(Manifest.permission.POST_NOTIFICATIONS)),
        microphone = context.granted(Manifest.permission.RECORD_AUDIO),
        localNetwork = LocalNetwork.granted(context),
        fullScreen = graph.notifications.canUseFullScreenIntent(),
        appBatteryFree = pm.isIgnoringBatteryOptimizations(context.packageName),
        distributor = dist,
        distributorLabel = graph.push.label(dist),
        distributorBatteryFree = dist == null || pm.isIgnoringBatteryOptimizations(dist),
        distributors = graph.push.distributors(),
    )
}

/** Re-reads [SetupState] whenever the screen comes back (the user returns from system settings). */
@Composable
fun rememberSetupState(vararg keys: Any?): Pair<SetupState, () -> Unit> {
    val context = LocalContext.current
    var tick by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        tick++
        onPauseOrDispose {}
    }
    val state = remember(tick, *keys) { readSetup(context) }
    return state to { tick++ }
}

fun Context.openUrl(url: String) = runCatching {
    startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
}

@SuppressLint("BatteryLife") // self-hosted, sideloaded: the call must ring in Doze
fun Context.requestIgnoreBatteryOptimizations() = runCatching {
    startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
}.recoverCatching { startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)) }

fun Context.openAppDetails(pkg: String) = runCatching {
    startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$pkg")))
}

fun Context.openFullScreenSettings() = runCatching {
    if (Build.VERSION.SDK_INT >= 34) {
        startActivity(Intent(Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT, Uri.parse("package:$packageName")))
    }
}.recoverCatching { openAppDetails(packageName) }

fun Context.openNotificationSettings() = runCatching {
    startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
}

/**
 * The list of things that must be right for Claude's calls to ring through, each with a fix-it button.
 * With [onlyProblems], items that are fine are hidden.
 */
@Composable
fun SetupChecklist(
    setup: SetupState,
    settings: AppSettings,
    onPickDistributor: () -> Unit,
    onTestPush: () -> Unit,
    onlyProblems: Boolean = false,
) {
    val context = LocalContext.current
    val permissions = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {}
    val pushOk = settings.lastPushReceivedAt > 0 && settings.pushError == null

    val items = buildList {
        add(
            CheckItem(
                ok = setup.distributor != null,
                title = if (setup.distributor != null) "Push über ${setup.distributorLabel}" else "Push-Verteiler wählen",
                detail = when {
                    setup.distributor != null -> "UnifiedPush-Verteiler eingerichtet"
                    setup.distributors.isEmpty() -> "Kein UnifiedPush-Verteiler installiert. Installiere z. B. ntfy aus F-Droid."
                    else -> "Über den Verteiler erreicht dich der Server, auch wenn die App geschlossen ist."
                },
                action = when {
                    setup.distributor != null -> null
                    setup.distributors.isEmpty() -> "ntfy holen" to { context.openUrl(NTFY_FDROID) }
                    else -> "Auswählen" to onPickDistributor
                },
            ),
        )
        add(
            CheckItem(
                ok = pushOk,
                title = if (pushOk) "Push kommt an" else "Push noch nicht bestätigt",
                detail = settings.pushError ?: if (pushOk) "Letzter Push: ${relativeTime(settings.lastPushReceivedAt)}"
                else "Der Server schickt einen Test-Push, sobald der Verteiler einen Endpunkt liefert.",
                action = if (setup.distributor != null) "Test-Push" to onTestPush else null,
                warnOnly = settings.pushError == null,
            ),
        )
        add(
            CheckItem(
                ok = setup.notifications,
                title = "Benachrichtigungen",
                detail = "Nötig, damit das Handy klingelt und der Anruf im Vollbild erscheint.",
                action = "Erlauben" to {
                    if (Build.VERSION.SDK_INT >= 33 && !context.granted(Manifest.permission.POST_NOTIFICATIONS)) {
                        permissions.launch(arrayOf(Manifest.permission.POST_NOTIFICATIONS))
                    } else {
                        context.openNotificationSettings()
                    }
                },
            ),
        )
        add(
            CheckItem(
                ok = setup.microphone,
                title = "Mikrofon",
                detail = "Damit Claude dich hören kann.",
                action = "Erlauben" to { permissions.launch(arrayOf(Manifest.permission.RECORD_AUDIO)) },
            ),
        )
        if (!setup.localNetwork && LocalNetwork.looksLocal(settings.pairing?.serverUrl)) {
            add(
                CheckItem(
                    ok = false,
                    title = "Lokales Netzwerk",
                    detail = "Android 17 verlangt eine Erlaubnis, damit die App deinen Server im Heimnetz erreicht. Ohne sie kommen keine Anrufe durch.",
                    action = "Erlauben" to { permissions.launch(arrayOf(LocalNetwork.PERMISSION)) },
                ),
            )
        }
        add(
            CheckItem(
                ok = setup.fullScreen,
                title = "Anrufe im Vollbild",
                detail = "Android 14 verlangt dafür eine eigene Erlaubnis. Ohne sie erscheint der Anruf bei gesperrtem Bildschirm nur als Benachrichtigung.",
                action = "Einstellungen" to { context.openFullScreenSettings() },
            ),
        )
        add(
            CheckItem(
                ok = setup.appBatteryFree,
                title = "Akku-Optimierung für Claude Call aus",
                detail = "Sonst kann Android den Anruf im Ruhezustand verzögern.",
                action = "Ausschalten" to { context.requestIgnoreBatteryOptimizations() },
                warnOnly = true,
            ),
        )
        setup.distributor?.let { pkg ->
            add(
                CheckItem(
                    ok = setup.distributorBatteryFree,
                    title = "Akku-Optimierung für ${setup.distributorLabel} aus",
                    detail = "Der Verteiler muss im Hintergrund verbunden bleiben, sonst kommen Anrufe im Doze-Modus zu spät. Unter „Akku“ auf „Nicht eingeschränkt“ stellen.",
                    action = "App-Einstellungen" to { context.openAppDetails(pkg) },
                    warnOnly = true,
                ),
            )
        }
    }
    val shown = if (onlyProblems) items.filter { !it.ok } else items
    if (shown.isEmpty()) return
    Card(
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(vertical = 8.dp)) {
            shown.forEachIndexed { i, item ->
                if (i > 0) HorizontalDivider(Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.outlineVariant)
                CheckRow(item)
            }
        }
    }
}

private data class CheckItem(
    val ok: Boolean,
    val title: String,
    val detail: String,
    val action: Pair<String, () -> Unit>?,
    /** Not fatal: shown in amber rather than red. */
    val warnOnly: Boolean = false,
)

@Composable
private fun CheckRow(item: CheckItem) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.Top,
    ) {
        Icon(
            if (item.ok) Icons.Filled.CheckCircle else Icons.Outlined.ErrorOutline,
            contentDescription = if (item.ok) "In Ordnung" else "Offen",
            tint = when {
                item.ok -> MaterialTheme.colorScheme.tertiary
                item.warnOnly -> Amber
                else -> MaterialTheme.colorScheme.error
            },
            modifier = Modifier.padding(top = 2.dp).size(20.dp),
        )
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Text(item.title, style = MaterialTheme.typography.titleSmall)
            if (!item.ok || item.detail.startsWith("Letzter")) {
                Text(item.detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            val action = item.action
            if (!item.ok && action != null) {
                FilledTonalButton(onClick = action.second, modifier = Modifier.padding(top = 6.dp)) { Text(action.first) }
            }
        }
    }
}

private val Amber = androidx.compose.ui.graphics.Color(0xFFC98A12)

@Composable
fun DistributorDialog(
    distributors: List<Distributor>,
    current: String?,
    onPick: (Distributor) -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text("Push-Verteiler") },
        text = {
            if (distributors.isEmpty()) {
                Text("Es ist kein UnifiedPush-Verteiler installiert. ntfy gibt es kostenlos bei F-Droid; es funktioniert mit ntfy.sh oder einem eigenen ntfy-Server.")
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(
                        "Über diese App weckt der Server dein Handy, wenn Claude anruft.",
                        style = MaterialTheme.typography.bodyMedium,
                        modifier = Modifier.padding(bottom = 8.dp),
                    )
                    distributors.forEach { d ->
                        Row(
                            Modifier.fillMaxWidth()
                                .selectable(selected = d.packageName == current, role = Role.RadioButton) { onPick(d) }
                                .padding(vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            RadioButton(selected = d.packageName == current, onClick = null)
                            Spacer(Modifier.width(12.dp))
                            Column {
                                Text(d.label, style = MaterialTheme.typography.bodyLarge)
                                Text(d.packageName, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            if (distributors.isEmpty()) {
                TextButton(onClick = { context.openUrl(NTFY_FDROID) }) { Text("ntfy bei F-Droid") }
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text("Schließen") } },
    )
}

fun relativeTime(epochMs: Long, now: Long = System.currentTimeMillis()): String {
    if (epochMs <= 0) return "nie"
    val s = (now - epochMs) / 1000
    return when {
        s < 10 -> "gerade eben"
        s < 60 -> "vor $s s"
        s < 3600 -> "vor ${s / 60} min"
        s < 86400 -> "vor ${s / 3600} h"
        else -> "vor ${s / 86400} Tagen"
    }
}
