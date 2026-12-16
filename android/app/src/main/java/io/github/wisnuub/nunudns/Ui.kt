package io.github.wisnuub.nunudns

import android.app.StatusBarManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

// Same palette as the Windows app.
private val Bg = Color(0xFF0E1016)
private val CardColor = Color(0xFF161A24)
private val Selected = Color(0xFF15223B)
private val Border = Color(0xFF252B3A)
private val TextColor = Color(0xFFE6E8EE)
private val Muted = Color(0xFF8D95A8)
private val Dim = Color(0xFF6B7489)
private val Accent = Color(0xFF3B82F6)
private val Green = Color(0xFF4ADE80)
private val Red = Color(0xFFEF4444)
private val Yellow = Color(0xFFFACC15)

private enum class Tab(val label: String, val icon: Int) {
    Home("Home", R.drawable.ic_shield),
    Activity("Activity", R.drawable.ic_activity),
    Settings("Settings", R.drawable.ic_settings),
}

private sealed interface Probe {
    data object Untested : Probe
    data object Testing : Probe
    data class Done(val ms: Int) : Probe
    data class Failed(val error: String) : Probe
}

@Composable
fun App(connect: () -> Unit) {
    var tab by rememberSaveable { mutableStateOf(Tab.Home) }
    BackHandler(tab != Tab.Home) { tab = Tab.Home }
    val status by Vpn.status.collectAsStateWithLifecycle()
    val notice by Vpn.notice.collectAsStateWithLifecycle()

    MaterialTheme(colorScheme = darkColorScheme(primary = Accent, background = Bg, surface = CardColor, onSurface = TextColor)) {
        Scaffold(
            containerColor = Bg,
            contentColor = TextColor,
            bottomBar = {
                NavigationBar(containerColor = CardColor, tonalElevation = 0.dp) {
                    Tab.entries.forEach { t ->
                        NavigationBarItem(
                            selected = tab == t,
                            onClick = { tab = t },
                            icon = { Icon(painterResource(t.icon), null, Modifier.size(22.dp)) },
                            label = { Text(t.label) },
                            colors = NavigationBarItemDefaults.colors(
                                selectedIconColor = TextColor, selectedTextColor = TextColor, indicatorColor = Accent.copy(alpha = 0.35f),
                                unselectedIconColor = Muted, unselectedTextColor = Muted,
                            ),
                        )
                    }
                }
            },
        ) { insets ->
            Box(Modifier.fillMaxSize().padding(insets), contentAlignment = Alignment.TopCenter) {
                Column(Modifier.widthIn(max = 560.dp).fillMaxSize().padding(horizontal = 20.dp)) {
                    Row(Modifier.padding(top = 16.dp), verticalAlignment = Alignment.Bottom) {
                        Text("NunuDNS", fontSize = 28.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                        Text("v${BuildConfig.VERSION_NAME}", fontSize = 12.sp, color = Dim, modifier = Modifier.padding(bottom = 4.dp))
                    }
                    Text("Encrypted DNS for Android", fontSize = 14.sp, color = Muted)
                    Spacer(Modifier.height(14.dp))
                    notice?.let { NoticeBar(it) }
                    when (tab) {
                        Tab.Home -> Home(status, connect)
                        Tab.Activity -> Activity(status is Status.On)
                        Tab.Settings -> SettingsTab()
                    }
                }
            }
        }
    }
}

@Composable
private fun NoticeBar(n: Notice) {
    Surface(
        color = if (n.isError) Color(0xFF2E1418) else Color(0xFF121E33),
        border = BorderStroke(1.dp, (if (n.isError) Red else Accent).copy(alpha = 0.5f)),
        shape = RoundedCornerShape(12.dp),
        modifier = Modifier.fillMaxWidth().padding(bottom = 12.dp),
    ) {
        Row(Modifier.padding(start = 14.dp, end = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(n.text, fontSize = 13.sp, lineHeight = 18.sp, modifier = Modifier.weight(1f).padding(vertical = 12.dp))
            TextButton(onClick = { Vpn.notice.value = null }) { Text("OK", color = Muted) }
        }
    }
}

@Composable
private fun Panel(content: @Composable ColumnScope.() -> Unit) {
    Surface(color = CardColor, border = BorderStroke(1.dp, Border), shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), content = content)
    }
}

@Composable
private fun SectionTitle(text: String, modifier: Modifier = Modifier) =
    Text(text, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, color = Muted, modifier = modifier)

@Composable
private fun Hint(text: String, modifier: Modifier = Modifier, color: Color = Dim, size: TextUnit = 13.sp) =
    Text(text, fontSize = size, lineHeight = 18.sp, color = color, modifier = modifier)

@Composable
private fun StatusDot(color: Color, pulse: Boolean) {
    val halo = if (pulse) {
        rememberInfiniteTransition(label = "pulse")
            .animateFloat(0.15f, 0.5f, infiniteRepeatable(tween(700), RepeatMode.Reverse), label = "halo").value
    } else {
        0.25f
    }
    Canvas(Modifier.size(18.dp)) {
        drawCircle(color.copy(alpha = halo))
        drawCircle(color, radius = size.minDimension * 0.28f)
    }
}

// ---------------------------------------------------------------- Home

@Composable
private fun Home(status: Status, connect: () -> Unit) {
    val ctx = LocalContext.current
    val prefs = remember { Prefs(ctx) }
    val scope = rememberCoroutineScope()
    var provider by remember(status) { mutableStateOf(prefs.provider) }
    var mode by remember(status) { mutableStateOf(prefs.mode) }
    val probes = remember { mutableStateListOf<Probe>().apply { repeat(Core.providers.size) { add(Probe.Untested) } } }
    val busy = status is Status.Busy

    fun choose(p: Int, m: Mode) {
        provider = p
        mode = m
        prefs.provider = p
        prefs.mode = m
        if (status is Status.On) connect()
    }

    Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 20.dp)) {
        StatusCard(status)

        Spacer(Modifier.height(14.dp))
        Button(
            onClick = { if (status is Status.On) Vpn.disconnect(ctx) else connect() },
            enabled = !busy,
            shape = RoundedCornerShape(14.dp),
            colors = ButtonDefaults.buttonColors(
                containerColor = if (status is Status.On) Red else Accent, contentColor = Color.White,
                disabledContainerColor = Border, disabledContentColor = Muted,
            ),
            modifier = Modifier.fillMaxWidth().height(56.dp),
        ) {
            Text(if (busy) "Please wait" else if (status is Status.On) "Disconnect" else "Connect", fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
        }

        SectionTitle("PROTOCOL", Modifier.padding(top = 22.dp, bottom = 8.dp))
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Mode.entries.forEach { m ->
                val active = m == mode
                Surface(
                    onClick = {
                        if (!active) {
                            probes.indices.forEach { probes[it] = Probe.Untested }
                            val from = Core.providers[provider]
                            if (from.supports(m)) {
                                choose(provider, m)
                            } else {
                                val to = Core.providers.indexOfFirst { it.supports(m) }
                                choose(to, m)
                                Vpn.notice.value = Notice("${from.name} doesn't offer ${m.label}, switched to ${Core.providers[to].name}.", false)
                            }
                        }
                    },
                    enabled = !busy,
                    color = if (active) Selected else CardColor,
                    border = BorderStroke(1.dp, if (active) Accent else Border),
                    shape = RoundedCornerShape(12.dp),
                    modifier = Modifier.weight(1f).height(46.dp),
                ) {
                    Box(contentAlignment = Alignment.Center) {
                        Text(m.short, fontSize = 14.sp, color = if (active) TextColor else Muted, maxLines = 1)
                    }
                }
            }
        }
        Hint(mode.hint, Modifier.padding(top = 8.dp))

        Row(Modifier.padding(top = 14.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            SectionTitle("DNS SERVER", Modifier.weight(1f))
            TextButton(
                enabled = probes.none { it == Probe.Testing },
                onClick = {
                    Core.providers.forEachIndexed { i, p ->
                        if (!p.supports(mode)) return@forEachIndexed
                        probes[i] = Probe.Testing
                        val tested = mode
                        scope.launch {
                            val result = withContext(Dispatchers.IO) {
                                runCatching { Core.probe(i, tested.ordinal) }.fold({ Probe.Done(it) }, { Probe.Failed(it.message.orEmpty()) })
                            }
                            if (tested == mode) probes[i] = result
                        }
                    }
                },
            ) { Text("Test speed") }
        }
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Core.providers.forEachIndexed { i, p ->
                val usable = p.supports(mode)
                ServerCard(p, i == provider, usable, enabled = usable && !busy, probes[i]) { if (i != provider) choose(i, mode) }
            }
        }
    }
}

@Composable
private fun StatusCard(status: Status) = Panel {
    val (color, title) = when (status) {
        Status.Off -> Dim to "Not protected"
        is Status.Busy -> Yellow to "${status.text}..."
        is Status.On -> Green to "Protected"
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        StatusDot(color, status is Status.Busy)
        Text(title, fontSize = 19.sp, fontWeight = FontWeight.SemiBold, color = if (status == Status.Off) TextColor else color)
    }
    val detail = if (status is Status.On) {
        "${Core.providers[status.provider].name} via ${status.mode.label}" + if (status.latencyMs > 0) ", ${status.latencyMs} ms" else ""
    } else {
        "DNS lookups go to your internet provider without encryption."
    }
    Hint(detail, Modifier.padding(top = 6.dp), Muted)

    if (status is Status.On) {
        val stats by polled(Stats(0, 0, 0, 0)) { Core.stats() }
        val hit = if (stats.queries > 0) stats.cached * 100 / stats.queries else 0
        Row(Modifier.padding(top = 14.dp)) {
            listOf("${stats.queries}" to "Lookups", "$hit%" to "From cache", "${stats.avgMs} ms" to "Avg lookup", "${stats.errors}" to "Failed")
                .forEach { (value, caption) ->
                    Column(Modifier.weight(1f)) {
                        Text(value, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
                        Text(caption, fontSize = 12.sp, color = Dim, maxLines = 1)
                    }
                }
        }
    }
}

@Composable
private fun ServerCard(p: Provider, selected: Boolean, usable: Boolean, enabled: Boolean, probe: Probe, onClick: () -> Unit) {
    Surface(
        onClick = onClick,
        enabled = enabled,
        color = if (selected) Selected else CardColor,
        border = BorderStroke(1.dp, if (selected) Accent else Border),
        shape = RoundedCornerShape(12.dp),
        modifier = Modifier.fillMaxWidth().alpha(if (usable) 1f else 0.5f),
    ) {
        Row(Modifier.padding(horizontal = 16.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(p.name, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                Text(p.description, fontSize = 13.sp, color = Muted)
            }
            when {
                !usable -> Text("No DNSCrypt", fontSize = 12.sp, color = Muted)
                probe == Probe.Testing -> Text("testing", fontSize = 12.sp, color = Dim)
                probe is Probe.Done -> Text(
                    "${probe.ms} ms", fontSize = 13.sp, fontWeight = FontWeight.SemiBold,
                    color = if (probe.ms < 80) Green else if (probe.ms < 200) Yellow else Red,
                )
                probe is Probe.Failed -> Text("unreachable", fontSize = 12.sp, color = Red)
            }
        }
    }
}

/** Re-reads [read] every second while the screen is visible. */
@Composable
private fun <T> polled(initial: T, read: () -> T): androidx.compose.runtime.State<T> {
    val state = remember { mutableStateOf(initial) }
    val owner = LocalLifecycleOwner.current
    LaunchedEffect(owner) {
        owner.repeatOnLifecycle(Lifecycle.State.RESUMED) {
            while (true) {
                state.value = withContext(Dispatchers.Default) { read() }
                delay(1000)
            }
        }
    }
    return state
}

// ---------------------------------------------------------------- Activity

@Composable
private fun Activity(connected: Boolean) {
    val log by polled(emptyList()) { Core.log() }
    Row(verticalAlignment = Alignment.CenterVertically) {
        SectionTitle("RECENT LOOKUPS (${log.size})", Modifier.weight(1f))
        TextButton(onClick = { Core.clearLog() }, enabled = log.isNotEmpty()) { Text("Clear") }
    }
    if (log.isEmpty()) {
        Hint(
            if (connected) "Waiting for lookups..." else "Connect to see live DNS lookups here.",
            Modifier.padding(top = 24.dp), size = 14.sp,
        )
        return
    }
    LazyColumn(
        Modifier.fillMaxSize().padding(bottom = 12.dp).background(CardColor, RoundedCornerShape(14.dp)),
        contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
    ) {
        items(log) { e ->
            Row(Modifier.padding(vertical = 7.dp), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text(e.name, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text("${e.time}  ${e.type}" + if (e.kind == "failed") "  ${e.error}" else "", fontSize = 12.sp, color = Dim, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                val (text, color) = when {
                    e.kind == "cached" -> "cached" to Green
                    e.kind == "failed" -> "failed" to Red
                    e.rcode == 3 -> "not found" to Muted
                    e.rcode != 0 -> "error ${e.rcode}" to Yellow
                    else -> "${e.ms} ms" to TextColor
                }
                Text(text, fontSize = 13.sp, color = color, textAlign = TextAlign.End, modifier = Modifier.padding(start = 10.dp))
            }
        }
    }
}

// ---------------------------------------------------------------- Settings

@Composable
private fun SettingsTab() {
    val ctx = LocalContext.current
    val prefs = remember { Prefs(ctx) }
    Column(Modifier.verticalScroll(rememberScrollState()).padding(bottom = 20.dp)) {
        SectionTitle("STARTUP", Modifier.padding(bottom = 8.dp))
        Panel {
            var atStartup by remember { mutableStateOf(prefs.connectAtStartup) }
            val toggle = { v: Boolean ->
                atStartup = v
                prefs.connectAtStartup = v
            }
            Row(
                Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(role = Role.Switch) { toggle(!atStartup) },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("Connect when the phone starts", fontSize = 15.sp, modifier = Modifier.weight(1f))
                Switch(atStartup, toggle, colors = SwitchDefaults.colors(checkedTrackColor = Accent, checkedThumbColor = Color.White))
            }
            Hint("For a stricter setup, turn on Always-on VPN for NunuDNS in Android's VPN settings.", Modifier.padding(top = 4.dp, bottom = 10.dp))
            Action("Open VPN settings") { ctx.open(Intent(Settings.ACTION_VPN_SETTINGS)) }
        }

        if (Build.VERSION.SDK_INT >= 33) {
            SectionTitle("QUICK SETTINGS", Modifier.padding(top = 18.dp, bottom = 8.dp))
            Panel {
                Hint("Connect and disconnect from the panel you swipe down from the top of the screen.", Modifier.padding(bottom = 10.dp), Muted)
                Action("Add the NunuDNS tile") {
                    ctx.getSystemService(StatusBarManager::class.java).requestAddTileService(
                        ComponentName(ctx, DnsTileService::class.java), ctx.getString(R.string.app_name),
                        Icon.createWithResource(ctx, R.drawable.ic_shield), ctx.mainExecutor,
                    ) { result ->
                        if (result == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED) {
                            Vpn.notice.value = Notice("The NunuDNS tile is already in Quick Settings.", false)
                        }
                    }
                }
            }
        }

        SectionTitle("TROUBLESHOOTING", Modifier.padding(top = 18.dp, bottom = 8.dp))
        Panel {
            Action("Clear DNS cache") {
                Core.clearCache()
                Vpn.notice.value = Notice("DNS cache cleared.", false)
            }
            Hint("Chrome can use its own DNS. If lookups from it don't show up in Activity, turn off Use secure DNS in Chrome's privacy settings.", Modifier.padding(top = 10.dp))
        }

        SectionTitle("ABOUT", Modifier.padding(top = 18.dp, bottom = 8.dp))
        Panel {
            Hint("NunuDNS uses Android's VPN feature to handle DNS on your phone. Your traffic does not go through a VPN server. Android allows one VPN at a time, so it can't run together with apps like Tailscale.", color = Muted)
            Spacer(Modifier.height(10.dp))
            Action("Source code on GitHub") { ctx.open(Intent(Intent.ACTION_VIEW, Uri.parse("https://github.com/wisnuub/nunudns"))) }
        }
    }
}

@Composable
private fun Action(text: String, onClick: () -> Unit) =
    OutlinedButton(onClick, shape = RoundedCornerShape(10.dp), border = BorderStroke(1.dp, Border)) { Text(text, color = TextColor) }

private fun Context.open(intent: Intent) {
    runCatching { startActivity(intent) }.onFailure { Vpn.notice.value = Notice("This phone has no app to open that.", true) }
}
