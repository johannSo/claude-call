package io.github.johannso.claudecall.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.Bluetooth
import androidx.compose.material.icons.filled.Call
import androidx.compose.material.icons.filled.CallEnd
import androidx.compose.material.icons.filled.Headset
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material.icons.filled.MicOff
import androidx.compose.material.icons.filled.PhoneInTalk
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.scale
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.johannso.claudecall.net.Agent
import io.github.johannso.claudecall.net.Phase
import io.github.johannso.claudecall.telecom.AudioRoute
import io.github.johannso.claudecall.telecom.CallStatus
import io.github.johannso.claudecall.telecom.CallUi
import io.github.johannso.claudecall.telecom.RouteType
import io.github.johannso.claudecall.telecom.TranscriptEntry
import io.github.johannso.claudecall.telecom.defaultReason
import io.github.johannso.claudecall.telecom.endReasonText
import io.github.johannso.claudecall.ui.theme.CallColors
import io.github.johannso.claudecall.ui.theme.Mono
import kotlinx.coroutines.delay

@Composable
fun CallScreen(
    state: CallUi,
    micDenied: Boolean,
    micLevel: () -> Double,
    onAnswer: () -> Unit,
    onDecline: () -> Unit,
    onHangup: () -> Unit,
    onMute: () -> Unit,
    onRoute: (AudioRoute) -> Unit,
    onDismissError: () -> Unit,
    onClose: () -> Unit,
) {
    Box(
        Modifier.fillMaxSize()
            .background(Brush.verticalGradient(listOf(CallColors.backgroundTop, CallColors.background, CallColors.background))),
    ) {
        Column(Modifier.fillMaxSize().safeDrawingPadding()) {
            when (state.status) {
                CallStatus.RINGING -> Incoming(state, micDenied, onAnswer, onDecline)
                CallStatus.CONNECTING, CallStatus.ACTIVE -> InCall(state, micLevel, onHangup, onMute, onRoute, onDismissError)
                CallStatus.ENDED, CallStatus.IDLE -> Ended(state, onClose)
            }
        }
    }
}

// --- incoming ---

@Composable
private fun Incoming(state: CallUi, micDenied: Boolean, onAnswer: () -> Unit, onDecline: () -> Unit) {
    Column(Modifier.fillMaxSize().padding(horizontal = 32.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Spacer(Modifier.height(72.dp))
        Text("Eingehender Anruf", color = CallColors.muted, style = MaterialTheme.typography.labelLarge)
        Spacer(Modifier.height(32.dp))
        PulsingAvatar(state.agent)
        Spacer(Modifier.height(28.dp))
        Text(
            state.agent.name,
            color = CallColors.onBackground, fontSize = 40.sp, lineHeight = 46.sp, fontWeight = FontWeight.SemiBold,
            textAlign = TextAlign.Center, maxLines = 2, overflow = TextOverflow.Ellipsis,
        )
        Spacer(Modifier.height(16.dp))
        Text(
            state.reason.ifBlank { defaultReason(state.agent) },
            color = CallColors.onBackground.copy(alpha = 0.85f),
            style = MaterialTheme.typography.bodyLarge,
            textAlign = TextAlign.Center,
        )
        if (micDenied) {
            Spacer(Modifier.height(16.dp))
            Text(
                "Ohne Mikrofon kann ${state.agent.name} dich nicht hören. Erlaube es in den App-Einstellungen.",
                color = CallColors.accent, style = MaterialTheme.typography.bodyMedium, textAlign = TextAlign.Center,
            )
        }
        Spacer(Modifier.weight(1f))
        Row(Modifier.fillMaxWidth().padding(bottom = 56.dp), horizontalArrangement = Arrangement.SpaceEvenly) {
            RoundAction("Ablehnen", Icons.Filled.CallEnd, CallColors.decline, onDecline)
            RoundAction("Annehmen", Icons.Filled.Call, CallColors.answer, onAnswer)
        }
    }
}

@Composable
private fun PulsingAvatar(agent: Agent) {
    val t = rememberInfiniteTransition(label = "ring")
    val p by t.animateFloat(0f, 1f, infiniteRepeatable(tween(1600, easing = LinearEasing), RepeatMode.Restart), label = "p")
    Box(contentAlignment = Alignment.Center, modifier = Modifier.size(180.dp)) {
        for (k in 0..1) {
            val f = (p + k * 0.5f) % 1f
            Box(
                Modifier.size(112.dp).scale(1f + f * 0.6f).alpha((1f - f) * 0.35f)
                    .background(CallColors.accent, CircleShape),
            )
        }
        AgentMark(agent, 112.dp)
    }
}

@Composable
private fun RoundAction(label: String, icon: ImageVector, color: Color, onClick: () -> Unit) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        FilledIconButton(
            onClick = onClick,
            colors = IconButtonDefaults.filledIconButtonColors(containerColor = color, contentColor = Color.White),
            modifier = Modifier.size(76.dp).semantics { contentDescription = label },
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(34.dp))
        }
        Spacer(Modifier.height(10.dp))
        Text(label, color = CallColors.onBackground, style = MaterialTheme.typography.labelLarge)
    }
}

// --- in call ---

@Composable
private fun ColumnScope.InCall(
    state: CallUi,
    micLevel: () -> Double,
    onHangup: () -> Unit,
    onMute: () -> Unit,
    onRoute: (AudioRoute) -> Unit,
    onDismissError: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        AgentMark(state.agent, 44.dp)
        Spacer(Modifier.width(14.dp))
        Column(Modifier.weight(1f)) {
            Text(
                state.agent.name, color = CallColors.onBackground, style = MaterialTheme.typography.titleLarge,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            PhaseLabel(state)
        }
        Elapsed(state.startedAt)
    }
    if (state.reason.isNotBlank()) {
        Text(
            state.reason,
            color = CallColors.muted,
            style = MaterialTheme.typography.bodyMedium,
            modifier = Modifier.padding(horizontal = 20.dp),
            maxLines = 2,
        )
    }
    state.error?.let {
        Row(
            Modifier.padding(horizontal = 20.dp, vertical = 8.dp).fillMaxWidth()
                .background(Color(0x33D9412F), RoundedCornerShape(12.dp)).padding(start = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(it, color = CallColors.onBackground, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
            TextButton(onClick = onDismissError) { Text("OK", color = CallColors.accent) }
        }
    }
    Transcript(state.transcript, state.speaking, Modifier.weight(1f))
    if (state.phase == Phase.LISTENING && !state.muted) MicMeter(micLevel)
    Controls(state, onHangup, onMute, onRoute)
}

@Composable
private fun PhaseLabel(state: CallUi) {
    val text = when {
        state.status == CallStatus.CONNECTING -> "Verbinde …"
        state.reconnecting -> "Verbindung wird wiederhergestellt …"
        state.muted && state.phase == Phase.LISTENING -> "Stumm – ${state.agent.name} hört nichts"
        state.phase == Phase.LISTENING -> "Hört zu"
        state.phase == Phase.THINKING -> "Denkt nach …"
        state.phase == Phase.SPEAKING -> "Spricht"
        else -> "Verbunden"
    }
    val color = when {
        state.reconnecting -> CallColors.accent
        state.phase == Phase.LISTENING && !state.muted -> Color(0xFF7FD69A)
        else -> CallColors.muted
    }
    AnimatedContent(text, transitionSpec = { fadeIn(tween(150)) togetherWith fadeOut(tween(150)) }, label = "phase") {
        Text(it, color = color, style = MaterialTheme.typography.bodyMedium)
    }
}

@Composable
private fun Elapsed(startedAt: Long) {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(startedAt) {
        while (true) {
            now = System.currentTimeMillis()
            delay(500)
        }
    }
    if (startedAt <= 0) return
    val s = ((now - startedAt) / 1000).coerceAtLeast(0)
    Text("%d:%02d".format(s / 60, s % 60), color = CallColors.muted, style = MaterialTheme.typography.titleMedium.merge(Mono))
}

@Composable
private fun Transcript(lines: List<TranscriptEntry>, speaking: String?, modifier: Modifier) {
    val list = rememberLazyListState()
    val count = lines.size + (if (speaking != null) 1 else 0)
    LaunchedEffect(count, speaking) { if (count > 0) list.animateScrollToItem(count - 1) }
    if (count == 0) {
        Box(modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
            Text("Das Gespräch erscheint hier.", color = CallColors.muted.copy(alpha = 0.6f), style = MaterialTheme.typography.bodyMedium)
        }
        return
    }
    LazyColumn(
        state = list,
        modifier = modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        items(lines.size) { i -> Bubble(lines[i].role, lines[i].text, lines[i].interrupted, live = false) }
        if (speaking != null) item(key = "live") { Bubble("assistant", speaking, interrupted = false, live = true) }
    }
}

@Composable
private fun Bubble(role: String, text: String, interrupted: Boolean, live: Boolean) {
    val user = role == "user"
    Row(Modifier.fillMaxWidth(), horizontalArrangement = if (user) Arrangement.End else Arrangement.Start) {
        Column(
            Modifier.widthIn(max = 300.dp)
                .background(if (user) CallColors.bubbleUser else CallColors.bubbleAgent, RoundedCornerShape(18.dp))
                .padding(horizontal = 14.dp, vertical = 10.dp)
                .alpha(if (live) 0.8f else 1f),
        ) {
            Text(text, color = CallColors.onBackground, style = MaterialTheme.typography.bodyLarge)
            if (interrupted) Text("unterbrochen", color = CallColors.muted, style = MaterialTheme.typography.labelSmall)
        }
    }
}

@Composable
private fun MicMeter(level: () -> Double) {
    var v by remember { mutableFloatStateOf(0f) }
    LaunchedEffect(Unit) {
        while (true) {
            v = (level() * 6).coerceIn(0.0, 1.0).toFloat()
            delay(80)
        }
    }
    Box(Modifier.fillMaxWidth().padding(horizontal = 80.dp).height(4.dp).clip(CircleShape).background(CallColors.control)) {
        Box(Modifier.fillMaxWidth(v).height(4.dp).background(Color(0xFF7FD69A)))
    }
}

@Composable
private fun Controls(state: CallUi, onHangup: () -> Unit, onMute: () -> Unit, onRoute: (AudioRoute) -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(top = 20.dp, bottom = 40.dp),
        horizontalArrangement = Arrangement.SpaceEvenly,
        verticalAlignment = Alignment.Top,
    ) {
        Toggle(
            label = if (state.muted) "Stumm an" else "Stumm",
            icon = if (state.muted) Icons.Filled.MicOff else Icons.Filled.Mic,
            active = state.muted,
            onClick = onMute,
        )
        RouteButton(state, onRoute)
        RoundAction("Auflegen", Icons.Filled.CallEnd, CallColors.decline, onHangup)
    }
}

@Composable
private fun RouteButton(state: CallUi, onRoute: (AudioRoute) -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val current = state.route
    val routes = state.routes
    val speaker = routes.firstOrNull { it.type == RouteType.SPEAKER }
    val earpiece = routes.firstOrNull { it.type == RouteType.EARPIECE } ?: routes.firstOrNull { it.type == RouteType.WIRED }
    val simple = routes.none { it.type == RouteType.BLUETOOTH }
    Box {
        Toggle(
            label = current?.name ?: "Audio",
            icon = routeIcon(current?.type),
            active = current?.type == RouteType.SPEAKER,
            enabled = routes.size > 1,
            onClick = {
                if (simple && speaker != null && earpiece != null) onRoute(if (current?.type == RouteType.SPEAKER) earpiece else speaker)
                else menu = true
            },
        )
        DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
            routes.forEach { r ->
                DropdownMenuItem(
                    text = { Text(r.name + if (r.id == current?.id) "  ✓" else "") },
                    leadingIcon = { Icon(routeIcon(r.type), null) },
                    onClick = {
                        menu = false
                        onRoute(r)
                    },
                )
            }
        }
    }
}

private fun routeIcon(t: RouteType?): ImageVector = when (t) {
    RouteType.SPEAKER -> Icons.AutoMirrored.Filled.VolumeUp
    RouteType.BLUETOOTH -> Icons.Filled.Bluetooth
    RouteType.WIRED -> Icons.Filled.Headset
    else -> Icons.Filled.PhoneInTalk
}

@Composable
private fun Toggle(label: String, icon: ImageVector, active: Boolean, enabled: Boolean = true, onClick: () -> Unit) {
    Column(horizontalAlignment = Alignment.CenterHorizontally, modifier = Modifier.width(96.dp)) {
        FilledIconButton(
            onClick = onClick,
            enabled = enabled,
            colors = IconButtonDefaults.filledIconButtonColors(
                containerColor = if (active) CallColors.controlActive else CallColors.control,
                contentColor = if (active) CallColors.background else CallColors.onBackground,
                disabledContainerColor = CallColors.control.copy(alpha = 0.08f),
                disabledContentColor = CallColors.muted.copy(alpha = 0.5f),
            ),
            modifier = Modifier.size(76.dp).semantics { contentDescription = label },
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(30.dp))
        }
        Spacer(Modifier.height(10.dp))
        Text(label, color = CallColors.onBackground, style = MaterialTheme.typography.labelLarge, maxLines = 1, textAlign = TextAlign.Center)
    }
}

// --- ended ---

@Composable
private fun Ended(state: CallUi, onClose: () -> Unit) {
    Column(Modifier.fillMaxSize().padding(32.dp), horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
        AgentMark(state.agent, 88.dp)
        Spacer(Modifier.height(24.dp))
        Text("Anruf beendet", color = CallColors.onBackground, style = MaterialTheme.typography.headlineSmall)
        Spacer(Modifier.height(8.dp))
        Text(endReasonText(state.endReason, state.agent), color = CallColors.muted, style = MaterialTheme.typography.bodyLarge)
        Spacer(Modifier.height(32.dp))
        TextButton(onClick = onClose) { Text("Schließen", color = CallColors.accent) }
    }
}
