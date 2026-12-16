package io.github.wisnuub.nunudns

import android.app.PendingIntent
import android.content.Intent
import android.net.VpnService
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch

class DnsTileService : TileService() {
    private var watching: CoroutineScope? = null

    override fun onStartListening() {
        watching?.cancel()
        watching = CoroutineScope(Job() + Dispatchers.Main).also { it.launch { Vpn.status.collect(::render) } }
    }

    override fun onStopListening() {
        watching?.cancel()
        watching = null
    }

    private fun render(status: Status) {
        val tile = qsTile ?: return
        tile.state = if (status == Status.Off) Tile.STATE_INACTIVE else Tile.STATE_ACTIVE
        if (Build.VERSION.SDK_INT >= 29) {
            tile.subtitle = when (status) {
                is Status.On -> Core.providers[status.provider].name
                is Status.Busy -> "Connecting"
                Status.Off -> "Off"
            }
        }
        tile.updateTile()
    }

    override fun onClick() {
        when {
            Vpn.status.value != Status.Off -> Vpn.disconnect(this)
            VpnService.prepare(this) == null -> Vpn.connect(this)
            else -> openApp() // the first connection needs Android's VPN consent dialog
        }
    }

    @Suppress("DEPRECATION", "StartActivityAndCollapseDeprecated")
    private fun openApp() {
        val intent = Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(PendingIntent.getActivity(this, 0, intent, PendingIntent.FLAG_IMMUTABLE))
        } else {
            startActivityAndCollapse(intent)
        }
    }
}
