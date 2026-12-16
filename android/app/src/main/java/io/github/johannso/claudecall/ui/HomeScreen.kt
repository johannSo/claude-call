package io.github.johannso.claudecall.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.List
import androidx.compose.material.icons.outlined.Call
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.data.AppSettings
import io.github.johannso.claudecall.net.ApiClient
import io.github.johannso.claudecall.net.DeviceInfo
import io.github.johannso.claudecall.telecom.CallStatus
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

private sealed interface ServerState {
    data object Loading : ServerState
    data class Ok(val device: DeviceInfo) : ServerState
    data class Failed(val message: String) : ServerState
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun HomeScreen(settings: AppSettings, onCalls: () -> Unit, onSettings: () -> Unit) {
    val context = LocalContext.current
    val graph = App.graph(context)
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    val call by graph.calls.state.collectAsState()
    val pairing = settings.pairing ?: return
    var server by remember { mutableStateOf<ServerState>(ServerState.Loading) }
    var refreshTick by remember { mutableStateOf(0) }
    var requesting by remember { mutableStateOf(false) }
    var picking by remember { mutableStateOf(false) }
    val (setup, refreshSetup) = rememberSetupState(settings)

    LifecycleResumeEffect(Unit) {
        refreshTick++
        onPauseOrDispose {}
    }
    // Server status, refreshed on resume and when a push arrives (the server's push status changes then).
    LaunchedEffect(refreshTick, settings.lastPushReceivedAt, settings.pushEndpoint) {
        server = runCatching { ApiClient(pairing.serverUrl, pairing.token).me() }
            .fold({ ServerState.Ok(it) }, { ServerState.Failed(pairingError(context, it, pairing.serverUrl)) })
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Claude Call") },
                actions = {
                    IconButton(onClick = onCalls) { Icon(Icons.AutoMirrored.Outlined.List, contentDescription = "Anrufliste") }
                    IconButton(onClick = onSettings) { Icon(Icons.Outlined.Settings, contentDescription = "Einstellungen") }
                },
            )
        },
        snackbarHost = { SnackbarHost(snackbar) },
    ) { pad ->
        Column(
            Modifier.fillMaxSize().padding(pad).verticalScroll(rememberScrollState()).padding(horizontal = 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (call.live) {
                Card(
                    onClick = { context.startActivity(CallActivity.open(context)) },
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.tertiaryContainer),
                    modifier = Modifier.fillMaxWidth(),
                ) {
                    Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                        Icon(Icons.Outlined.Call, contentDescription = null)
                        Spacer(Modifier.width(12.dp))
                        Text(
                            if (call.status == CallStatus.RINGING) "${call.agent.name} ruft an – öffnen" else "Laufender Anruf – zurück zum Gespräch",
                            style = MaterialTheme.typography.titleSmall,
                        )
                    }
                }
            }

            StatusCard(pairing.serverUrl, server, settings) { refreshTick++ }

            Button(
                onClick = {
                    requesting = true
                    scope.launch {
                        val r = runCatching { ApiClient(pairing.serverUrl, pairing.token).testCall() }
                        requesting = false
                        snackbar.showSnackbar(
                            r.fold({ "Testanruf angefordert, das Handy klingelt gleich." }, { "Testanruf fehlgeschlagen: ${pairingError(it)}" }),
                        )
                    }
                },
                enabled = !requesting && !call.live && server is ServerState.Ok,
                modifier = Modifier.fillMaxWidth().height(56.dp),
            ) {
                if (requesting) {
                    CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp, color = MaterialTheme.colorScheme.onPrimary)
                } else {
                    Icon(Icons.Outlined.Call, contentDescription = null)
                    Spacer(Modifier.width(12.dp))
                    Text("Testanruf anfordern")
                }
            }
            Text(
                "Der Echo-Bot ruft an und wiederholt, was du sagst. Sag „auflegen“, um das Gespräch zu beenden.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )

            SetupChecklist(
                setup = setup,
                settings = settings,
                onPickDistributor = { picking = true },
                onTestPush = {
                    scope.launch {
                        graph.push.sendTestPush().onSuccess { snackbar.showSnackbar("Test-Push verschickt") }
                    }
                },
                onlyProblems = true,
            )
            Spacer(Modifier.height(16.dp))
        }
    }
    if (picking) {
        DistributorDialog(
            distributors = setup.distributors,
            current = setup.distributor,
            onPick = {
                graph.push.use(it.packageName, pairing.vapidKey)
                picking = false
                refreshSetup()
            },
            onDismiss = { picking = false },
        )
    }
    // Keep "vor x s" fresh.
    LaunchedEffect(Unit) {
        while (true) {
            delay(15_000)
            refreshSetup()
        }
    }
}

@Composable
private fun StatusCard(serverUrl: String, server: ServerState, settings: AppSettings, onRetry: () -> Unit) {
    Card(
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            val (dot, title, detail) = when (server) {
                ServerState.Loading -> Triple(MaterialTheme.colorScheme.outline, "Verbinde …", serverUrl)
                is ServerState.Ok -> Triple(MaterialTheme.colorScheme.tertiary, "Server erreichbar", "$serverUrl · „${server.device.name}“")
                is ServerState.Failed -> Triple(MaterialTheme.colorScheme.error, "Server nicht erreichbar", server.message)
            }
            StatusLine(dot, title, detail, onClick = if (server is ServerState.Failed) onRetry else null)
            val push = (server as? ServerState.Ok)?.device
            val (pDot, pTitle, pDetail) = when {
                settings.pushError != null -> Triple(MaterialTheme.colorScheme.error, "Push gestört", settings.pushError)
                push?.pushStatus == "ok" && settings.lastPushReceivedAt > 0 ->
                    Triple(MaterialTheme.colorScheme.tertiary, "Push funktioniert", "Zuletzt angekommen ${relativeTime(settings.lastPushReceivedAt)}")
                push?.pushStatus == "error" || push?.pushStatus == "gone" ->
                    Triple(MaterialTheme.colorScheme.error, "Push gestört", push.pushError ?: "Der Server kann dein Handy nicht erreichen")
                settings.pushEndpoint == null -> Triple(MaterialTheme.colorScheme.outline, "Push nicht eingerichtet", "Wähle unten einen Verteiler")
                else -> Triple(Color(0xFFC98A12), "Push eingerichtet", "Noch kein Test-Push angekommen")
            }
            StatusLine(pDot, pTitle, pDetail)
        }
    }
}

@Composable
private fun StatusLine(dot: Color, title: String, detail: String, onClick: (() -> Unit)? = null) {
    Row(
        Modifier.fillMaxWidth().let { if (onClick != null) it.clickable(onClick = onClick) else it },
        verticalAlignment = Alignment.Top,
    ) {
        Box(Modifier.padding(top = 6.dp).size(10.dp).background(dot, CircleShape))
        Spacer(Modifier.width(12.dp))
        Column {
            Text(title, style = MaterialTheme.typography.titleSmall)
            Text(detail, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (onClick != null) Text("Tippen zum Wiederholen", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary)
        }
    }
}
