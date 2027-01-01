package local.upow.testnet1.miner

import android.app.PendingIntent
import android.content.Context

/**
 * Play Store flavor disables on-device foreground mining services completely.
 */
object MinerServiceBridge {
    fun startForeground(context: Context) = Unit

    fun stopForeground(context: Context) = Unit

    fun stopMinerPendingIntent(context: Context): PendingIntent? = null
}
