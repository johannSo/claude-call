package io.github.johannso.claudecall

import android.app.Application
import android.content.Context
import io.github.johannso.claudecall.data.SettingsRepository
import io.github.johannso.claudecall.net.ApiClient
import io.github.johannso.claudecall.push.PushRegistrar
import io.github.johannso.claudecall.telecom.CallController
import io.github.johannso.claudecall.telecom.CallNotifications
import io.github.johannso.claudecall.telecom.TelecomBridge
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

/** The app's singletons. Small enough that a hand-written graph beats a DI framework. */
class AppGraph(context: Context) {
    val app: Context = context.applicationContext
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    val settings = SettingsRepository(app)
    val notifications = CallNotifications(app)
    val telecom = TelecomBridge(app)
    val push = PushRegistrar(app, settings, notifications)

    /** Current ringtone setting, kept in memory because notifications are built synchronously. */
    @Volatile var ringtone: String = ""
        private set

    val calls = CallController(app, ::api, notifications, telecom) { ringtone }

    suspend fun api(): ApiClient? = settings.current().pairing?.let {
        runCatching { ApiClient(it.serverUrl, it.token) }.getOrNull()
    }

    fun start() {
        telecom.register()
        notifications.ensureChannels(ringtone)
        scope.launch {
            settings.settings.map { it.ringtone }.distinctUntilChanged().collect {
                ringtone = it
                notifications.ensureChannels(it)
            }
        }
        scope.launch {
            val s = settings.current()
            val p = s.pairing ?: return@launch
            // UnifiedPush recommends registering again on every start; unchanged endpoints are not re-sent.
            push.register(p.vapidKey)
        }
    }
}

class App : Application() {
    lateinit var graph: AppGraph
        private set

    override fun onCreate() {
        super.onCreate()
        graph = AppGraph(this)
        graph.start()
    }

    companion object {
        fun graph(context: Context): AppGraph = (context.applicationContext as App).graph
    }
}
