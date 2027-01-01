package local.upow.testnet1.miner

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import androidx.core.content.ContextCompat

object MinerServiceBridge {
    fun startForeground(context: Context) {
        runCatching {
            val intent = Intent(context, MinerForegroundService::class.java).apply {
                action = MinerForegroundService.ACTION_START
            }
            ContextCompat.startForegroundService(context, intent)
        }
    }

    fun stopForeground(context: Context) {
        runCatching {
            context.stopService(Intent(context, MinerForegroundService::class.java))
        }
    }

    fun stopMinerPendingIntent(context: Context): PendingIntent? {
        val intent = Intent(context, MinerForegroundService::class.java).apply {
            action = MinerForegroundService.ACTION_STOP
        }
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        return PendingIntent.getService(context, 902, intent, flags)
    }
}
