package io.github.johannso.claudecall.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.outlined.CallMissed
import androidx.compose.material.icons.automirrored.outlined.CallReceived
import androidx.compose.material.icons.outlined.CallEnd
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.net.CallDetail
import io.github.johannso.claudecall.net.CallRecord
import io.github.johannso.claudecall.net.PushPayload
import io.github.johannso.claudecall.telecom.endReasonText
import java.time.Duration
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.util.Locale

private val dateFmt = DateTimeFormatter.ofPattern("EEE, d. MMM, HH:mm", Locale.GERMAN)

private fun CallRecord.whenText(): String =
    PushPayload.parseInstant(createdAt)?.atZone(ZoneId.systemDefault())?.format(dateFmt) ?: createdAt

private fun CallRecord.durationText(): String? {
    val a = answeredAt?.let(PushPayload::parseInstant) ?: return null
    val e = endedAt?.let(PushPayload::parseInstant) ?: return null
    val s = Duration.between(a, e).seconds.coerceAtLeast(0)
    return if (s < 60) "$s s" else "${s / 60} min ${s % 60} s"
}

private fun CallRecord.who(): String = if (source == "test") "Testanruf" else agent.name

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CallListScreen(onBack: () -> Unit, onOpen: (String) -> Unit) {
    val graph = App.graph(LocalContext.current)
    var calls by remember { mutableStateOf<List<CallRecord>?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var refreshing by remember { mutableStateOf(false) }
    var tick by remember { mutableIntStateOf(0) }

    LaunchedEffect(tick) {
        refreshing = true
        val api = graph.api()
        runCatching { api!!.calls(limit = 100).calls }
            .onSuccess { calls = it; error = null }
            .onFailure { error = pairingError(it) }
        refreshing = false
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Anrufliste") },
                navigationIcon = { IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Zurück") } },
            )
        },
    ) { pad ->
        PullToRefreshBox(isRefreshing = refreshing, onRefresh = { tick++ }, modifier = Modifier.padding(pad).fillMaxSize()) {
            val list = calls
            when {
                list == null && error != null -> Message(error!!)
                list == null -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                list.isEmpty() -> Message("Noch keine Anrufe.")
                else -> LazyColumn(Modifier.fillMaxSize()) {
                    error?.let { item { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(16.dp)) } }
                    items(list, key = { it.id }) { c ->
                        val missed = c.answeredAt == null
                        ListItem(
                            headlineContent = { Text(c.reason.ifBlank { "Anruf" }, maxLines = 2, overflow = TextOverflow.Ellipsis) },
                            supportingContent = {
                                Text(
                                    listOfNotNull(c.who(), c.whenText(), c.durationText() ?: endReasonText(c.endReason, c.agent).takeIf { c.status == "ended" })
                                        .joinToString(" · "),
                                )
                            },
                            leadingContent = { AgentMark(c.agent, 40.dp) },
                            trailingContent = {
                                Icon(
                                    when {
                                        missed -> Icons.AutoMirrored.Outlined.CallMissed
                                        c.status == "ended" -> Icons.Outlined.CallEnd
                                        else -> Icons.AutoMirrored.Outlined.CallReceived
                                    },
                                    contentDescription = if (missed) "Nicht angenommen" else "Angenommen",
                                    tint = if (missed) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                            },
                            modifier = Modifier.clickable { onOpen(c.id) },
                        )
                        HorizontalDivider(Modifier.padding(start = 72.dp), color = MaterialTheme.colorScheme.outlineVariant)
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun CallDetailScreen(id: String, onBack: () -> Unit) {
    val graph = App.graph(LocalContext.current)
    var detail by remember { mutableStateOf<CallDetail?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(id) {
        runCatching { graph.api()!!.call(id) }.onSuccess { detail = it }.onFailure { error = pairingError(it) }
    }
    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    val call = detail?.call
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (call != null) AgentMark(call.agent, 32.dp)
                        Text(call?.who() ?: "Anruf", maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                },
                navigationIcon = { IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Zurück") } },
            )
        },
    ) { pad ->
        val d = detail
        when {
            d == null && error != null -> Box(Modifier.padding(pad)) { Message(error!!) }
            d == null -> Box(Modifier.padding(pad).fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
            else -> LazyColumn(
                Modifier.padding(pad).fillMaxSize(),
                contentPadding = PaddingValues(16.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                item {
                    Column(Modifier.padding(bottom = 8.dp)) {
                        Text(d.call.reason, style = MaterialTheme.typography.titleMedium)
                        Text(
                            listOfNotNull(d.call.whenText(), d.call.durationText(), endReasonText(d.call.endReason, d.call.agent)).joinToString(" · "),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
                val lines = d.transcript.orEmpty()
                if (lines.isEmpty()) item { Text("Kein Transkript gespeichert.", color = MaterialTheme.colorScheme.onSurfaceVariant) }
                items(lines.size) { i ->
                    val l = lines[i]
                    TranscriptBubble(l.role, d.call.agent.name, l.text, l.interrupted)
                }
            }
        }
    }
}

@Composable
private fun TranscriptBubble(role: String, agent: String, text: String, interrupted: Boolean) {
    val user = role == "user"
    Row(Modifier.fillMaxWidth(), horizontalArrangement = if (user) Arrangement.End else Arrangement.Start) {
        Surface(
            color = if (user) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainerHigh,
            shape = RoundedCornerShape(18.dp),
            modifier = Modifier.widthIn(max = 320.dp),
        ) {
            Column(Modifier.padding(horizontal = 14.dp, vertical = 10.dp)) {
                Text(if (user) "Du" else agent, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text(text, style = MaterialTheme.typography.bodyMedium)
                if (interrupted) Text("unterbrochen", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}

@Composable
private fun Message(text: String) {
    Box(Modifier.fillMaxSize().padding(32.dp), contentAlignment = Alignment.Center) {
        Text(text, style = MaterialTheme.typography.bodyLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}
