package local.upow.testnet1.miner

import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.ServiceCompat
import local.upow.testnet1.notifications.UpowNotifier

/**
 * Foreground service used ONLY in the directTestnet flavor when the user explicitly opts into
 * background mining for the current session with notification permission granted.
 * Returns START_NOT_STICKY so Android never silently restarts mining after process death or reboot.
 */
class MinerForegroundService : Service() {
    companion object {
        const val ACTION_START = "local.upow.testnet1.action.MINER_START"
        const val ACTION_STOP = "local.upow.testnet1.action.MINER_STOP"
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            MinerController.stop(applicationContext, "notification_stop")
            stopSelf()
            return START_NOT_STICKY
        }
        val cur = MinerController.state.value
        val notif = UpowNotifier.buildMiningNotification(
            applicationContext,
            statusLabel = if (cur.isRunning) cur.stateLabel.replaceFirstChar { it.uppercase() } else "Starting",
            hps = cur.sessionHps,
            dutyPct = cur.dutyPct,
            tempC = cur.safety.tempCelsius,
        )
        val fgsType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
        } else {
            0
        }
        ServiceCompat.startForeground(
            this,
            UpowNotifier.NOTIF_ID_MINING,
            notif,
            fgsType,
        )
        return START_NOT_STICKY
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        MinerController.stopSync(applicationContext, "task_removed")
        stopSelf()
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        if (MinerController.state.value.isRunning) {
            MinerController.stopSync(applicationContext, "service_destroyed")
        }
        ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }
}
