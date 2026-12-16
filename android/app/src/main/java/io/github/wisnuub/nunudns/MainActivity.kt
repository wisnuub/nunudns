package io.github.wisnuub.nunudns

import android.Manifest
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.VpnService
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult

class MainActivity : ComponentActivity() {
    private val askVpn = registerForActivityResult(StartActivityForResult()) {
        if (VpnService.prepare(this) == null) {
            Vpn.connect(this)
        } else {
            Vpn.notice.value = Notice("NunuDNS needs Android's VPN permission to handle DNS. It only carries DNS lookups, on your phone.", true)
        }
    }

    // Connecting works either way; without it the status notification just stays hidden.
    private val askNotifications = registerForActivityResult(RequestPermission()) { connectWithConsent() }

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge(SystemBarStyle.dark(Color.TRANSPARENT), SystemBarStyle.dark(Color.TRANSPARENT))
        super.onCreate(savedInstanceState)
        setContent { App(connect = ::connect) }
        // Android killed us while connected: pick up where we left off.
        if (Prefs(this).wanted && Vpn.status.value == Status.Off) Vpn.resume(this)
    }

    private fun connect() {
        Vpn.notice.value = null
        val canAsk = Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED &&
            !getPreferences(MODE_PRIVATE).getBoolean("asked_notifications", false)
        if (canAsk) {
            getPreferences(MODE_PRIVATE).edit().putBoolean("asked_notifications", true).apply()
            askNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        } else {
            connectWithConsent()
        }
    }

    private fun connectWithConsent() {
        val consent = VpnService.prepare(this)
        if (consent == null) Vpn.connect(this) else askVpn.launch(consent)
    }
}
