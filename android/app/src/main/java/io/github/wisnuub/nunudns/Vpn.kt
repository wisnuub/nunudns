package io.github.wisnuub.nunudns

import android.content.Context
import android.content.Intent
import android.net.VpnService
import androidx.core.content.ContextCompat
import kotlinx.coroutines.flow.MutableStateFlow

sealed interface Status {
    data object Off : Status
    data class Busy(val text: String) : Status
    data class On(val provider: Int, val mode: Mode, val latencyMs: Int) : Status
}

data class Notice(val text: String, val isError: Boolean)

/** What the UI, the tile and the service share. The service is the only writer of [status]. */
object Vpn {
    val status = MutableStateFlow<Status>(Status.Off)
    val notice = MutableStateFlow<Notice?>(null)

    /** Connects, or switches server when already connected. VPN consent must have been given. */
    fun connect(ctx: Context) = start(ctx, DnsVpnService.CONNECT)

    /** For boot and updates: connects even if the network isn't up yet. Does nothing without VPN consent. */
    fun resume(ctx: Context) {
        if (VpnService.prepare(ctx) == null) start(ctx, DnsVpnService.RESUME)
    }

    fun disconnect(ctx: Context) {
        if (status.value != Status.Off) ctx.startService(intent(ctx, DnsVpnService.DISCONNECT))
    }

    private fun start(ctx: Context, action: String) = ContextCompat.startForegroundService(ctx, intent(ctx, action))

    fun intent(ctx: Context, action: String): Intent = Intent(ctx, DnsVpnService::class.java).setAction(action)
}

class Prefs(ctx: Context) {
    private val p = ctx.getSharedPreferences("nunudns", Context.MODE_PRIVATE)

    var provider: Int
        get() = p.getString("provider", null)?.let { name -> Core.providers.indexOfFirst { it.name == name } }?.takeIf { it >= 0 } ?: 0
        set(v) = p.edit().putString("provider", Core.providers[v].name).apply()

    var mode: Mode
        get() = Mode.entries.find { it.name == p.getString("mode", null) } ?: Mode.DOH
        set(v) = p.edit().putString("mode", v.name).apply()

    var connectAtStartup: Boolean
        get() = p.getBoolean("connect_at_startup", false)
        set(v) = p.edit().putBoolean("connect_at_startup", v).apply()

    /** True while the user wants to be connected, so a killed service or an app update can pick up again. */
    var wanted: Boolean
        get() = p.getBoolean("wanted", false)
        set(v) = p.edit().putBoolean("wanted", v).apply()
}
