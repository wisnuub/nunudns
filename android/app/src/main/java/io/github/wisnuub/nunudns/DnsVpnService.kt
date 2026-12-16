package io.github.wisnuub.nunudns

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.VpnService
import android.os.Build
import android.system.OsConstants
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import java.io.IOException

/**
 * A VPN that only carries DNS: the one address routed into it is our own virtual DNS server, so
 * everything else keeps using the normal network. Nothing leaves the phone through a VPN server.
 */
class DnsVpnService : VpnService() {
    /** One thread, so connect, switch and disconnect can never overlap. */
    @OptIn(ExperimentalCoroutinesApi::class)
    private val work = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(1))
    private val prefs by lazy { Prefs(this) }
    private var networkCallback: ConnectivityManager.NetworkCallback? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == DISCONNECT) {
            work.launch { disconnect() }
            return START_NOT_STICKY
        }
        // Null means Android restarted us after killing the process.
        if (intent == null && !prefs.wanted) {
            stopSelf()
            return START_NOT_STICKY
        }
        startForeground(NOTIFICATION, notification(Vpn.status.value))
        val byUser = intent?.action == CONNECT
        work.launch { connect(byUser) }
        return START_STICKY
    }

    private fun connect(byUser: Boolean) {
        val provider = prefs.provider
        val mode = prefs.mode.takeIf { Core.providers[provider].supports(it) } ?: Mode.DOH
        val name = Core.providers[provider].name
        val before = Vpn.status.value
        if (before is Status.On) {
            if (before.provider == provider && before.mode == mode) return
            show(Status.Busy("Switching to $name"))
            try {
                show(Status.On(provider, mode, Core.switchTo(provider, mode.ordinal)))
            } catch (e: IOException) {
                prefs.provider = before.provider
                prefs.mode = before.mode
                Vpn.notice.value = Notice(e.message.orEmpty(), true)
                show(before)
            }
            return
        }

        show(Status.Busy("Connecting to $name"))
        try {
            val latency = Core.connect(provider, mode.ordinal, byUser)
            val tunnel = openTunnel() ?: throw IOException("Android did not allow the VPN. Open NunuDNS and tap Connect again.")
            Core.attach(tunnel, MTU)
            prefs.wanted = true
            StartReceiver.watch(this, true)
            watchNetwork()
            show(Status.On(provider, mode, latency))
        } catch (e: Exception) {
            Vpn.notice.value = Notice(e.message ?: e.toString(), true)
            disconnect()
        }
    }

    private fun openTunnel(): Int? = Builder()
        .setSession(getString(R.string.app_name))
        .addAddress(CLIENT_IP, 32)
        .addDnsServer(DNS_IP)
        .addRoute(DNS_IP, 32)
        // Without this Android would block IPv6 for every app, since the tunnel is IPv4 only.
        .allowFamily(OsConstants.AF_INET6)
        // Our own lookups to the DNS server must not loop back into the tunnel.
        .addDisallowedApplication(packageName)
        .setMtu(MTU)
        .setConfigureIntent(openApp())
        .apply { if (Build.VERSION.SDK_INT >= 29) setMetered(false) }
        .establish()
        ?.detachFd()

    private fun disconnect() {
        prefs.wanted = false
        StartReceiver.watch(this, false)
        close()
        show(Status.Off)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun close() {
        networkCallback?.let { connectivity.unregisterNetworkCallback(it) }
        networkCallback = null
        Core.stop()
    }

    /** Another VPN app took over, or the user turned the VPN off in Android's settings. */
    override fun onRevoke() {
        work.launch {
            disconnect()
            Vpn.notice.value = Notice("Android disconnected NunuDNS because another VPN was started. Only one VPN can run at a time.", true)
        }
    }

    override fun onDestroy() {
        work.cancel()
        if (Vpn.status.value != Status.Off) {
            close()
            Vpn.status.value = Status.Off
        }
        super.onDestroy()
    }

    private val connectivity get() = getSystemService(ConnectivityManager::class.java)

    /** We are excluded from the tunnel, so our default network is the real Wi-Fi or mobile one. */
    private fun watchNetwork() {
        val cb = object : ConnectivityManager.NetworkCallback() {
            private var last: Network? = null
            private var warned = false

            override fun onAvailable(network: Network) {
                if (last != null && last != network) Core.networkChanged()
                last = network
            }

            override fun onLinkPropertiesChanged(network: Network, link: LinkProperties) {
                val host = if (Build.VERSION.SDK_INT >= 28) link.privateDnsServerName else null
                if (host != null && !warned) {
                    warned = true
                    Vpn.notice.value = Notice("Private DNS is set to $host in Android settings, which blocks lookups while NunuDNS is connected. Set it to Off or Automatic under Network & internet, Private DNS.", true)
                }
            }
        }
        connectivity.registerDefaultNetworkCallback(cb)
        networkCallback = cb
    }

    private fun show(status: Status) {
        Vpn.status.value = status
        if (status != Status.Off) getSystemService(NotificationManager::class.java).notify(NOTIFICATION, notification(status))
    }

    private fun openApp(): PendingIntent =
        PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)

    private fun notification(status: Status): Notification {
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(CHANNEL, "Connection status", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) },
        )
        val (title, text) = when (status) {
            is Status.On -> "Protected by ${Core.providers[status.provider].name}" to status.mode.label
            is Status.Busy -> "${status.text}..." to null
            Status.Off -> "Connecting..." to null
        }
        val stop = PendingIntent.getService(this, 1, Vpn.intent(this, DISCONNECT), PendingIntent.FLAG_IMMUTABLE)
        return NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_shield)
            .setColor(0xFF3B82F6.toInt())
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(openApp())
            .setOngoing(true)
            .setShowWhen(false)
            .setOnlyAlertOnce(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(0, "Disconnect", stop)
            .build()
    }

    companion object {
        const val CONNECT = "io.github.wisnuub.nunudns.CONNECT"
        const val RESUME = "io.github.wisnuub.nunudns.RESUME"
        const val DISCONNECT = "io.github.wisnuub.nunudns.DISCONNECT"
        private const val CHANNEL = "status"
        private const val NOTIFICATION = 1
        private const val CLIENT_IP = "10.111.222.1"
        private const val DNS_IP = "10.111.222.2"
        private const val MTU = 8192
    }
}
