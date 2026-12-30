package local.upow.testnet1.notifications

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import local.upow.testnet1.MainActivity
import local.upow.testnet1.R
import local.upow.testnet1.miner.MinerForegroundService
import java.util.Locale

/**
 * Deduplicated, lock-screen-redacted notification channels for U-PoW Android.
 * Channels:
 * - upow_mining: Quiet ongoing foreground-service notification with Stop action.
 * - upow_blocks: Candidate found vs accepted block confirmation alerts.
 * - upow_transfers: Verified incoming credit alerts (amounts/addresses redacted on lock screen).
 */
object UpowNotifier {
    const val CHANNEL_MINING = "upow_mining"
    const val CHANNEL_BLOCKS = "upow_blocks"
    const val CHANNEL_TRANSFERS = "upow_transfers"
    const val NOTIF_ID_MINING = 4101
    const val EXTRA_DEST = "extra_dest"

    private val seenLock = Any()
    private val seenEvents = LinkedHashSet<String>()

    fun ensureChannels(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        nm.createNotificationChannels(
            listOf(
                NotificationChannel(
                    CHANNEL_MINING,
                    "Mining session",
                    NotificationManager.IMPORTANCE_LOW,
                ).apply {
                    description = "Ongoing status and Stop button for an explicitly started mining session."
                    setShowBadge(false)
                },
                NotificationChannel(
                    CHANNEL_BLOCKS,
                    "Block events",
                    NotificationManager.IMPORTANCE_DEFAULT,
                ).apply {
                    description = "Notifications when a candidate is submitted or accepted on UPOW-TESTNET-2."
                },
                NotificationChannel(
                    CHANNEL_TRANSFERS,
                    "Incoming transfers",
                    NotificationManager.IMPORTANCE_DEFAULT,
                ).apply {
                    description = "Notifications for new incoming testnet transfers (redacted on lock screen)."
                },
            ),
        )
    }

    fun hasNotificationPermission(context: Context): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return ContextCompat.checkSelfPermission(
                context,
                Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
        }
        return NotificationManagerCompat.from(context).areNotificationsEnabled()
    }

    private fun openAppIntent(context: Context, dest: String, requestCode: Int): PendingIntent {
        val intent = Intent(context, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            putExtra(EXTRA_DEST, dest)
        }
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        return PendingIntent.getActivity(context, requestCode, intent, flags)
    }

    private fun stopMinerIntent(context: Context): PendingIntent {
        val intent = Intent(context, MinerForegroundService::class.java).apply {
            action = MinerForegroundService.ACTION_STOP
        }
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        return PendingIntent.getService(context, 902, intent, flags)
    }

    fun buildMiningNotification(
        context: Context,
        statusLabel: String,
        hps: Double,
        dutyPct: Int,
        tempC: Float,
    ): Notification {
        ensureChannels(context)
        val hpsStr = String.format(Locale.US, "%.2f H/s", hps)
        val tempStr = if (tempC > 0f) String.format(Locale.US, " · %.1f°C", tempC) else ""
        return NotificationCompat.Builder(context, CHANNEL_MINING)
            .setSmallIcon(R.drawable.upow_mark)
            .setContentTitle("U-PoW Miner · $statusLabel")
            .setContentText("$hpsStr · CPU $dutyPct%$tempStr")
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setSilent(true)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setContentIntent(openAppIntent(context, "miner", 901))
            .addAction(0, "Stop", stopMinerIntent(context))
            .build()
    }

    private fun safeNotify(context: Context, notificationId: Int, notification: Notification) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            return
        }
        try {
            NotificationManagerCompat.from(context).notify(notificationId, notification)
        } catch (_: SecurityException) {
        }
    }

    fun updateMiningNotification(
        context: Context,
        statusLabel: String,
        hps: Double,
        dutyPct: Int,
        tempC: Float,
    ) {
        if (!hasNotificationPermission(context)) return
        val n = buildMiningNotification(context, statusLabel, hps, dutyPct, tempC)
        safeNotify(context, NOTIF_ID_MINING, n)
    }

    private fun markOnce(dedupKey: String): Boolean = synchronized(seenLock) {
        if (!seenEvents.add(dedupKey)) return false
        while (seenEvents.size > 400) {
            val first = seenEvents.first()
            seenEvents.remove(first)
        }
        true
    }

    fun notifyBlockEvent(context: Context, dedupKey: String, accepted: Boolean, title: String, detail: String) {
        if (!hasNotificationPermission(context)) return
        if (!markOnce(dedupKey)) return
        ensureChannels(context)
        val publicVer = NotificationCompat.Builder(context, CHANNEL_BLOCKS)
            .setSmallIcon(R.drawable.upow_mark)
            .setContentTitle(if (accepted) "U-PoW block accepted" else "U-PoW candidate found")
            .setContentText("Open U-PoW to inspect mining status.")
            .build()
        val n = NotificationCompat.Builder(context, CHANNEL_BLOCKS)
            .setSmallIcon(R.drawable.upow_mark)
            .setContentTitle(title)
            .setContentText(detail)
            .setAutoCancel(true)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(publicVer)
            .setContentIntent(openAppIntent(context, "miner", 903))
            .build()
        safeNotify(context, dedupKey.hashCode(), n)
    }

    fun notifyIncomingTransfer(
        context: Context,
        network: String,
        accountId: String,
        txid: String,
        amountFormatted: String,
        confirmed: Boolean,
    ) {
        if (!hasNotificationPermission(context)) return
        val key = "$network:$accountId:incoming:$txid:${if (confirmed) "c" else "p"}"
        if (!markOnce(key)) return
        ensureChannels(context)
        val publicVer = NotificationCompat.Builder(context, CHANNEL_TRANSFERS)
            .setSmallIcon(R.drawable.upow_mark)
            .setContentTitle("New U-PoW testnet activity")
            .setContentText("Unlock your device to view transfer details.")
            .build()
        val n = NotificationCompat.Builder(context, CHANNEL_TRANSFERS)
            .setSmallIcon(R.drawable.upow_mark)
            .setContentTitle(if (confirmed) "Received testnet UPOW" else "Incoming transfer pending")
            .setContentText("+$amountFormatted UPOW · ${txid.take(14)}…")
            .setAutoCancel(true)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setPublicVersion(publicVer)
            .setContentIntent(openAppIntent(context, "activity", 904))
            .build()
        safeNotify(context, "$accountId:$txid".hashCode(), n)
    }
}
