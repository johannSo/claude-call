package io.github.johannso.claudecall.ui

import android.app.Activity
import android.content.Intent
import android.media.RingtoneManager
import android.net.Uri
import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.BuildConfig
import io.github.johannso.claudecall.audio.WireCodec
import io.github.johannso.claudecall.data.AppSettings
import io.github.johannso.claudecall.net.ApiClient
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SettingsScreen(settings: AppSettings, onBack: () -> Unit, onUnpaired: () -> Unit) {
    val context = LocalContext.current
    val graph = App.graph(context)
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    val pairing = settings.pairing
    val (setup, refreshSetup) = rememberSetupState(settings)
    var picking by remember { mutableStateOf(false) }
    var editingServer by remember { mutableStateOf(false) }
    var confirmUnpair by remember { mutableStateOf(false) }

    val ringtonePicker = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { r ->
        if (r.resultCode != Activity.RESULT_OK) return@rememberLauncherForActivityResult
        val uri: Uri? = if (Build.VERSION.SDK_INT >= 33) {
            r.data?.getParcelableExtra(RingtoneManager.EXTRA_RINGTONE_PICKED_URI, Uri::class.java)
        } else {
            @Suppress("DEPRECATION") r.data?.getParcelableExtra(RingtoneManager.EXTRA_RINGTONE_PICKED_URI)
        }
        val default = RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
        scope.launch { graph.settings.setRingtone(if (uri == null) "silent" else if (uri == default) "" else uri.toString()) }
    }

    val ringtoneName = when (settings.ringtone) {
        "silent" -> "Lautlos (nur Vibration)"
        "" -> "Standard-Klingelton"
        else -> runCatching { RingtoneManager.getRingtone(context, Uri.parse(settings.ringtone))?.getTitle(context) }.getOrNull()
            ?: "Eigener Klingelton"
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Einstellungen") },
                navigationIcon = { IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Zurück") } },
            )
        },
        snackbarHost = { SnackbarHost(snackbar) },
    ) { pad ->
        Column(Modifier.padding(pad).fillMaxSize().verticalScroll(rememberScrollState())) {
            Section("Server")
            Item("Adresse", pairing?.serverUrl ?: "–") { editingServer = true }
            Item("Gerätename", pairing?.deviceName ?: "–")

            Section("Push")
            Item("Verteiler", setup.distributorLabel ?: "Keiner gewählt", "Antippen zum Wechseln") { picking = true }
            Item("Endpunkt", settings.pushEndpoint?.let { runCatching { Uri.parse(it).host }.getOrNull() } ?: "–")
            Item("Letzter Push", relativeTime(settings.lastPushReceivedAt), "Antippen für einen neuen Test") {
                scope.launch {
                    graph.push.sendTestPush().fold(
                        { snackbar.showSnackbar("Test-Push verschickt") },
                        { snackbar.showSnackbar("Test-Push fehlgeschlagen: ${pairingError(it)}") },
                    )
                }
            }
            settings.pushError?.let { Item("Fehler", it) }

            Section("Anruf")
            Item("Klingelton", ringtoneName) {
                val current = when (settings.ringtone) {
                    "silent" -> null
                    "" -> RingtoneManager.getDefaultUri(RingtoneManager.TYPE_RINGTONE)
                    else -> Uri.parse(settings.ringtone)
                }
                ringtonePicker.launch(
                    Intent(RingtoneManager.ACTION_RINGTONE_PICKER)
                        .putExtra(RingtoneManager.EXTRA_RINGTONE_TYPE, RingtoneManager.TYPE_RINGTONE)
                        .putExtra(RingtoneManager.EXTRA_RINGTONE_TITLE, "Klingelton für Claude")
                        .putExtra(RingtoneManager.EXTRA_RINGTONE_SHOW_SILENT, true)
                        .putExtra(RingtoneManager.EXTRA_RINGTONE_SHOW_DEFAULT, true)
                        .putExtra(RingtoneManager.EXTRA_RINGTONE_EXISTING_URI, current),
                )
            }
            Item("Audio", if (WireCodec.best() == WireCodec.OPUS) "Opus, 48 kHz" else "PCM, 16 kHz (kein Opus-Encoder)")

            Section("Gerät")
            Item("Entkoppeln", "Meldet das Handy beim Server ab und löscht das Token", danger = true) { confirmUnpair = true }
            Item("Version", BuildConfig.VERSION_NAME)
        }
    }

    if (picking) {
        DistributorDialog(
            distributors = setup.distributors,
            current = setup.distributor,
            onPick = {
                pairing?.let { p -> graph.push.use(it.packageName, p.vapidKey) }
                picking = false
                refreshSetup()
            },
            onDismiss = { picking = false },
        )
    }

    if (editingServer && pairing != null) {
        var text by remember { mutableStateOf(pairing.serverUrl) }
        var error by remember { mutableStateOf<String?>(null) }
        AlertDialog(
            onDismissRequest = { editingServer = false },
            title = { Text("Server-Adresse") },
            text = {
                Column {
                    Text(
                        "Wenn sich die Adresse deines Servers geändert hat (neue IP, Domain). Das Gerät bleibt gekoppelt.",
                        style = MaterialTheme.typography.bodyMedium,
                    )
                    OutlinedTextField(
                        value = text, onValueChange = { text = it }, singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                        isError = error != null,
                        supportingText = error?.let { { Text(it) } },
                        modifier = Modifier.fillMaxWidth().padding(top = 12.dp),
                    )
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    scope.launch {
                        val url = ApiClient.normalizeServerUrl(text)?.toString()?.trimEnd('/')
                        if (url == null) {
                            error = "Ungültige Adresse"
                            return@launch
                        }
                        runCatching { ApiClient(url, pairing.token).me() }
                            .onSuccess {
                                graph.settings.setServerUrl(url)
                                editingServer = false
                                snackbar.showSnackbar("Server erreichbar, Adresse gespeichert")
                            }
                            .onFailure { error = pairingError(context, it, url) }
                    }
                }) { Text("Prüfen und speichern") }
            },
            dismissButton = { TextButton(onClick = { editingServer = false }) { Text("Abbrechen") } },
        )
    }

    if (confirmUnpair) {
        AlertDialog(
            onDismissRequest = { confirmUnpair = false },
            title = { Text("Gerät entkoppeln?") },
            text = { Text("Claude kann dich auf diesem Handy dann nicht mehr anrufen. Zum erneuten Koppeln brauchst du einen neuen Code aus der Weboberfläche.") },
            confirmButton = {
                TextButton(onClick = {
                    confirmUnpair = false
                    scope.launch {
                        val serverOk = runCatching { graph.api()?.unpair() }.isSuccess
                        graph.push.unregister()
                        graph.settings.clearPairing()
                        if (!serverOk) snackbar.showSnackbar("Server nicht erreichbar – lokal entkoppelt. Entferne das Gerät auch in der Weboberfläche.")
                        onUnpaired()
                    }
                }) { Text("Entkoppeln", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = { TextButton(onClick = { confirmUnpair = false }) { Text("Abbrechen") } },
        )
    }
}

@Composable
private fun Section(title: String) {
    HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
    Text(
        title,
        style = MaterialTheme.typography.labelLarge,
        color = MaterialTheme.colorScheme.primary,
        modifier = Modifier.padding(start = 16.dp, top = 20.dp, bottom = 4.dp),
    )
}

@Composable
private fun Item(title: String, value: String, hint: String? = null, danger: Boolean = false, onClick: (() -> Unit)? = null) {
    ListItem(
        headlineContent = { Text(title, color = if (danger) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface) },
        supportingContent = {
            Column {
                Text(value)
                if (hint != null) Text(hint, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary)
            }
        },
        colors = ListItemDefaults.colors(containerColor = MaterialTheme.colorScheme.background),
        modifier = if (onClick != null) Modifier.clickable(onClick = onClick) else Modifier,
    )
}
