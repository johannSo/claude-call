package io.github.johannso.claudecall.ui

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.navigation.NavType
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.navigation.navArgument
import io.github.johannso.claudecall.App
import io.github.johannso.claudecall.data.AppSettings
import io.github.johannso.claudecall.data.PairingLink
import io.github.johannso.claudecall.ui.theme.ClaudeCallTheme

class MainActivity : ComponentActivity() {
    /** A claudecall://pair link opened from outside (camera app, browser). */
    private val incomingLink = mutableStateOf<PairingLink?>(null)

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        handle(intent)
        val graph = App.graph(this)
        setContent {
            ClaudeCallTheme {
                Surface(color = MaterialTheme.colorScheme.background, modifier = Modifier.fillMaxSize()) {
                    val settings by graph.settings.settings.collectAsState(initial = null)
                    val s = settings
                    if (s == null) {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator() }
                    } else {
                        AppNav(s, incomingLink.value) { incomingLink.value = null }
                    }
                }
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    override fun onResume() {
        super.onResume()
        // A push may have been lost (Doze, distributor hiccup): ask the server directly.
        App.graph(this).calls.checkServer()
    }

    private fun handle(intent: Intent?) {
        val data = intent?.data?.toString() ?: return
        PairingLink.parse(data)?.let { incomingLink.value = it }
    }
}

@Composable
private fun AppNav(settings: AppSettings, link: PairingLink?, consumeLink: () -> Unit) {
    val nav = rememberNavController()
    // Decided once: pairing flips to non-null in the middle of the pairing screen.
    val start = remember { if (settings.pairing == null) "pair" else "home" }
    LaunchedEffect(link) {
        // Navigating to the screen that is already shown would recreate it; it picks the link up itself.
        if (link != null && nav.currentDestination?.route != "pair") nav.navigate("pair") { launchSingleTop = true }
    }
    NavHost(navController = nav, startDestination = start) {
        composable("pair") {
            PairScreen(
                link = link,
                onLinkConsumed = consumeLink,
                onDone = {
                    nav.navigate("home") { popUpTo(0) { inclusive = true } }
                },
            )
        }
        composable("home") {
            HomeScreen(
                settings = settings,
                onCalls = { nav.navigate("calls") },
                onSettings = { nav.navigate("settings") },
            )
        }
        composable("calls") {
            CallListScreen(onBack = { nav.popBackStack() }, onOpen = { nav.navigate("call/$it") })
        }
        composable("call/{id}", arguments = listOf(navArgument("id") { type = NavType.StringType })) { entry ->
            CallDetailScreen(id = entry.arguments?.getString("id").orEmpty(), onBack = { nav.popBackStack() })
        }
        composable("settings") {
            SettingsScreen(
                settings = settings,
                onBack = { nav.popBackStack() },
                onUnpaired = { nav.navigate("pair") { popUpTo(0) { inclusive = true } } },
            )
        }
    }
}
