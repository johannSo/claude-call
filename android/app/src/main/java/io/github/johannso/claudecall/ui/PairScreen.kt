package io.github.johannso.claudecall.ui

import android.content.Context
import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.QrCodeScanner
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.data.AppSettings
import io.github.johannso.claudecall.data.Pairing
import io.github.johannso.claudecall.data.PairingLink
import io.github.johannso.claudecall.net.ApiClient
import io.github.johannso.claudecall.net.ApiException
import io.github.johannso.claudecall.data.LocalNetwork
import kotlinx.coroutines.launch
import java.io.IOException

@Composable
fun PairScreen(link: PairingLink?, onLinkConsumed: () -> Unit, onDone: () -> Unit) {
    val context = LocalContext.current
    val graph = App.graph(context)
    val settings by graph.settings.settings.collectAsState(initial = null)

    var server by rememberSaveable { mutableStateOf("") }
    var code by rememberSaveable { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    fun register(url: String, c: String) {
        // App scope: the code is single-use, so the request must not die with this screen
        // (e.g. when a deep link recreates it) after the server already accepted it.
        graph.scope.launch {
            error = pairWithServer(context, url, c).exceptionOrNull()?.let { pairingError(context, it, url) }
            busy = false
        }
    }

    // Android 17 silently blocks the home network without this permission; ask before the first request.
    var waitingForLan by remember { mutableStateOf<Pair<String, String>?>(null) }
    val lanPermission = androidx.activity.compose.rememberLauncherForActivityResult(
        androidx.activity.result.contract.ActivityResultContracts.RequestPermission(),
    ) { ok ->
        val (url, c) = waitingForLan ?: return@rememberLauncherForActivityResult
        waitingForLan = null
        if (ok) {
            register(url, c)
        } else {
            error = LAN_DENIED
            busy = false
        }
    }

    fun pair(url: String, c: String) {
        if (busy) return
        busy = true
        error = null
        graph.scope.launch {
            if (LocalNetwork.missingFor(context, url)) {
                waitingForLan = url to c
                lanPermission.launch(LocalNetwork.PERMISSION)
            } else {
                register(url, c)
            }
        }
    }

    val scanner = androidx.activity.compose.rememberLauncherForActivityResult(ScanContract()) { result ->
        val text = result.contents ?: return@rememberLauncherForActivityResult
        val l = PairingLink.parse(text)
        if (l == null) {
            error = "Das ist kein Claude-Call-QR-Code."
        } else {
            server = l.serverUrl
            code = l.code
            pair(l.serverUrl, l.code)
        }
    }

    LaunchedEffect(link) {
        if (link != null) {
            server = link.serverUrl
            code = link.code
            onLinkConsumed()
            pair(link.serverUrl, link.code)
        }
    }

    Column(
        Modifier.fillMaxSize().safeDrawingPadding().imePadding().verticalScroll(rememberScrollState())
            .padding(horizontal = 24.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        Spacer(Modifier.height(24.dp))
        Text("Claude Call", style = MaterialTheme.typography.headlineMedium)
        val s = settings
        if (s?.pairing == null) {
            Text(
                "Koppel dieses Handy mit deinem Claude-Call-Server. Den QR-Code findest du in der Weboberfläche unter „Handys“.",
                style = MaterialTheme.typography.bodyLarge,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
            Button(
                onClick = {
                    scanner.launch(
                        ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                            .setPrompt("QR-Code aus der Weboberfläche scannen")
                            .setBeepEnabled(false)
                            .setOrientationLocked(false),
                    )
                },
                enabled = !busy,
                modifier = Modifier.fillMaxWidth().height(56.dp),
            ) {
                Icon(Icons.Outlined.QrCodeScanner, contentDescription = null)
                Spacer(Modifier.width(12.dp))
                Text("QR-Code scannen")
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                HorizontalDivider(Modifier.weight(1f))
                Text("oder von Hand", Modifier.padding(horizontal = 12.dp), style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                HorizontalDivider(Modifier.weight(1f))
            }
            OutlinedTextField(
                value = server,
                onValueChange = { server = it },
                label = { Text("Server-Adresse") },
                placeholder = { Text("http://192.168.1.20:8080") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri, imeAction = ImeAction.Next, autoCorrectEnabled = false),
                modifier = Modifier.fillMaxWidth(),
            )
            OutlinedTextField(
                value = code,
                onValueChange = { code = it.trim() },
                label = { Text("Kopplungscode") },
                singleLine = true,
                keyboardOptions = KeyboardOptions(
                    capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, imeAction = ImeAction.Done,
                ),
                supportingText = { Text("Steht unter dem QR-Code und gilt 5 Minuten.") },
                modifier = Modifier.fillMaxWidth(),
            )
            error?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium) }
            OutlinedButton(
                onClick = { pair(server, code) },
                enabled = !busy && server.isNotBlank() && code.isNotBlank(),
                modifier = Modifier.fillMaxWidth().height(52.dp),
            ) {
                if (busy) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) else Text("Koppeln")
            }
        } else {
            SetupStep(s, onDone)
        }
    }
}

@Composable
private fun SetupStep(settings: AppSettings, onDone: () -> Unit) {
    val context = LocalContext.current
    val graph = App.graph(context)
    val scope = rememberCoroutineScope()
    val (setup, refresh) = rememberSetupState(settings)
    var picking by remember { mutableStateOf(false) }
    val pairing = settings.pairing ?: return

    // One distributor installed: just use it. Several: let the user choose.
    LaunchedEffect(setup.distributor, setup.distributors) {
        if (setup.distributor == null) {
            when (setup.distributors.size) {
                0 -> {}
                1 -> {
                    graph.push.use(setup.distributors.first().packageName, pairing.vapidKey)
                    refresh()
                }
                else -> picking = true
            }
        }
    }

    Text("Gekoppelt", style = MaterialTheme.typography.titleLarge)
    Text(
        "Dieses Handy heißt auf dem Server „${pairing.deviceName}“ (${pairing.serverUrl}). Jetzt noch Push und Berechtigungen:",
        style = MaterialTheme.typography.bodyLarge,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    SetupChecklist(
        setup = setup,
        settings = settings,
        onPickDistributor = { picking = true },
        onTestPush = { scope.launch { graph.push.sendTestPush() } },
    )
    Button(onClick = onDone, modifier = Modifier.fillMaxWidth().height(52.dp)) { Text("Fertig") }
    if (picking) {
        DistributorDialog(
            distributors = setup.distributors,
            current = setup.distributor,
            onPick = {
                graph.push.use(it.packageName, pairing.vapidKey)
                picking = false
                refresh()
            },
            onDismiss = { picking = false },
        )
    }
}

fun deviceName(context: Context): String =
    Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)?.takeIf { it.isNotBlank() }
        ?: "${Build.MANUFACTURER.replaceFirstChar { it.uppercase() }} ${Build.MODEL}"

/** Registers with the server and stores the pairing. Re-registers push with the saved distributor. */
suspend fun pairWithServer(context: Context, serverInput: String, code: String): Result<Pairing> = runCatching {
    val graph = App.graph(context)
    val url = ApiClient.normalizeServerUrl(serverInput) ?: throw IllegalArgumentException("Ungültige Server-Adresse")
    val base = url.toString().trimEnd('/')
    val r = ApiClient(base, null).register(code.trim(), deviceName(context))
    val pairing = Pairing(base, r.deviceId, r.name.ifBlank { deviceName(context) }, r.deviceToken, r.vapidPublicKey)
    graph.settings.savePairing(pairing)
    if (graph.push.current() != null) graph.push.register(pairing.vapidKey)
    pairing
}

const val LAN_DENIED = "Ohne die Erlaubnis für das lokale Netzwerk erreicht die App deinen Server im Heimnetz nicht. " +
    "Erlaube sie in den App-Einstellungen unter Berechtigungen."

/** Like [pairingError], but explains a timeout that is really Android blocking the home network. */
fun pairingError(context: Context, e: Throwable, serverUrl: String): String =
    if (e is IOException && !LocalNetwork.granted(context) && LocalNetwork.looksLocal(serverUrl)) LAN_DENIED
    else pairingError(e)

fun pairingError(e: Throwable): String = when (e) {
    is ApiException -> if (e.code == 401) "Kopplungscode ungültig oder abgelaufen. Erzeuge in der Weboberfläche einen neuen." else e.message.orEmpty()
    is IllegalArgumentException -> e.message ?: "Ungültige Eingabe"
    is IOException -> "Server nicht erreichbar: ${e.message}"
    else -> e.message ?: e.toString()
}
