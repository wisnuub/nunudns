package io.github.wisnuub.nunudns

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.SystemClock

/** Reconnects after a restart (if the user asked for that), after an app update, and after a crash. */
class StartReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        val prefs = Prefs(ctx)
        val go = when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED -> prefs.connectAtStartup
            Intent.ACTION_MY_PACKAGE_REPLACED, CHECK -> prefs.wanted
            else -> false
        }
        if (go && Vpn.status.value == Status.Off) Vpn.resume(ctx)
    }

    companion object {
        private const val CHECK = "io.github.wisnuub.nunudns.CHECK"
        private const val EVERY_MS = 5 * 60_000L

        /**
         * When Android kills a VPN app's process it unbinds the service before it would restart
         * it, so START_STICKY alone never brings the VPN back. This notices and reconnects.
         * It doesn't wake a sleeping phone: the check runs once the phone is awake anyway.
         */
        fun watch(ctx: Context, on: Boolean) {
            val alarms = ctx.getSystemService(AlarmManager::class.java)
            val check = PendingIntent.getBroadcast(ctx, 0, Intent(ctx, StartReceiver::class.java).setAction(CHECK), PendingIntent.FLAG_IMMUTABLE)
            if (on) {
                alarms.setRepeating(AlarmManager.ELAPSED_REALTIME, SystemClock.elapsedRealtime() + EVERY_MS, EVERY_MS, check)
            } else {
                alarms.cancel(check)
            }
        }
    }
}
