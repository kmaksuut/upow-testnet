package local.upow.testnet1.theme

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.dp

/**
 * Lightweight 24dp outline ImageVectors (zero material-icons-extended APK bloat).
 */
object UpowIcons {
    private fun vec(name: String, block: ImageVector.Builder.() -> Unit): ImageVector =
        ImageVector.Builder(
            name = name,
            defaultWidth = 24.dp,
            defaultHeight = 24.dp,
            viewportWidth = 24f,
            viewportHeight = 24f,
        ).apply(block).build()

    private val stroke = SolidColor(Color.White)

    val Overview: ImageVector by lazy {
        vec("Overview") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(3f, 10.5f); lineTo(12f, 3f); lineTo(21f, 10.5f)
                moveTo(5f, 9.5f); lineTo(5f, 20f); lineTo(19f, 20f); lineTo(19f, 9.5f)
                moveTo(9.5f, 20f); lineTo(9.5f, 14f); lineTo(14.5f, 14f); lineTo(14.5f, 20f)
            }
        }
    }

    val Wallet: ImageVector by lazy {
        vec("Wallet") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(3f, 7f); lineTo(3f, 18f); lineTo(21f, 18f); lineTo(21f, 7f); close()
                moveTo(3f, 7f); lineTo(17f, 4f); lineTo(18.5f, 7f)
                moveTo(15.5f, 12.5f); lineTo(21f, 12.5f)
            }
        }
    }

    val Miner: ImageVector by lazy {
        vec("Miner") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(13f, 2f); lineTo(4f, 14f); lineTo(11.5f, 14f); lineTo(10.5f, 22f); lineTo(20f, 10f); lineTo(12.5f, 10f); close()
            }
        }
    }

    val Activity: ImageVector by lazy {
        vec("Activity") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(3f, 12f); lineTo(7.5f, 12f); lineTo(10f, 5f); lineTo(14f, 19f); lineTo(16.5f, 12f); lineTo(21f, 12f)
            }
        }
    }

    val Settings: ImageVector by lazy {
        vec("Settings") {
            // Toothed gear outline with central opening (R22)
            path(stroke = stroke, strokeLineWidth = 1.85f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(12f, 15.2f)
                arcTo(3.2f, 3.2f, 0f, true, true, 12f, 8.8f)
                arcTo(3.2f, 3.2f, 0f, true, true, 12f, 15.2f)
                moveTo(19.4f, 15f)
                lineTo(20.9f, 16.2f)
                lineTo(19.2f, 19.2f)
                lineTo(17.3f, 18.6f)
                lineTo(15.6f, 19.6f)
                lineTo(15.2f, 21.5f)
                lineTo(8.8f, 21.5f)
                lineTo(8.4f, 19.6f)
                lineTo(6.7f, 18.6f)
                lineTo(4.8f, 19.2f)
                lineTo(3.1f, 16.2f)
                lineTo(4.6f, 15f)
                lineTo(4.6f, 13f)
                lineTo(3.1f, 11.8f)
                lineTo(4.8f, 8.8f)
                lineTo(6.7f, 9.4f)
                lineTo(8.4f, 8.4f)
                lineTo(8.8f, 6.5f)
                lineTo(15.2f, 6.5f)
                lineTo(15.6f, 8.4f)
                lineTo(17.3f, 9.4f)
                lineTo(19.2f, 8.8f)
                lineTo(20.9f, 11.8f)
                lineTo(19.4f, 13f)
                close()
            }
        }
    }

    val Send: ImageVector by lazy {
        vec("Send") {
            path(stroke = stroke, strokeLineWidth = 2f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(7f, 17f); lineTo(17f, 7f)
                moveTo(8f, 7f); lineTo(17f, 7f); lineTo(17f, 16f)
            }
        }
    }

    val Receive: ImageVector by lazy {
        vec("Receive") {
            path(stroke = stroke, strokeLineWidth = 2f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(17f, 7f); lineTo(7f, 17f)
                moveTo(16f, 17f); lineTo(7f, 17f); lineTo(7f, 8f)
            }
        }
    }

    val QrCode: ImageVector by lazy {
        vec("QrCode") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(3f, 3f); lineTo(10f, 3f); lineTo(10f, 10f); lineTo(3f, 10f); close()
                moveTo(14f, 3f); lineTo(21f, 3f); lineTo(21f, 10f); lineTo(14f, 10f); close()
                moveTo(3f, 14f); lineTo(10f, 14f); lineTo(10f, 21f); lineTo(3f, 21f); close()
                moveTo(14f, 14f); lineTo(17.5f, 14f); moveTo(14f, 17.5f); lineTo(14f, 21f)
                moveTo(17.5f, 21f); lineTo(21f, 21f); lineTo(21f, 17.5f)
            }
        }
    }

    val Copy: ImageVector by lazy {
        vec("Copy") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(9f, 9f); lineTo(20f, 9f); lineTo(20f, 20f); lineTo(9f, 20f); close()
                moveTo(15f, 9f); lineTo(15f, 4f); lineTo(4f, 4f); lineTo(4f, 15f); lineTo(9f, 15f)
            }
        }
    }

    val Eye: ImageVector by lazy {
        vec("Eye") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(2f, 12f); quadTo(7f, 5f, 12f, 5f); quadTo(17f, 5f, 22f, 12f)
                quadTo(17f, 19f, 12f, 19f); quadTo(7f, 19f, 2f, 12f); close()
                moveTo(12f, 15f); arcTo(3f, 3f, 0f, true, true, 12f, 9f); arcTo(3f, 3f, 0f, true, true, 12f, 15f)
            }
        }
    }

    val EyeOff: ImageVector by lazy {
        vec("EyeOff") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(3f, 3f); lineTo(21f, 21f)
                moveTo(10.6f, 5.2f); quadTo(16.7f, 5.5f, 22f, 12f)
                moveTo(2f, 12f); quadTo(5.8f, 17f, 10.6f, 18.6f)
                moveTo(14.5f, 17.8f); quadTo(18.8f, 16.2f, 22f, 12f)
            }
        }
    }

    val Flame: ImageVector by lazy {
        vec("Flame") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(12f, 2f)
                curveTo(16f, 7f, 19f, 10f, 19f, 14f)
                curveTo(19f, 18f, 16f, 21f, 12f, 21f)
                curveTo(8f, 21f, 5f, 18f, 5f, 14f)
                curveTo(5f, 10.5f, 7.5f, 8f, 9f, 6.5f)
                curveTo(9f, 9f, 10.5f, 10.5f, 11.5f, 10.5f)
                curveTo(12.5f, 8.5f, 12f, 5.5f, 12f, 2f)
                close()
            }
        }
    }

    val Shield: ImageVector by lazy {
        vec("Shield") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(12f, 2.5f); lineTo(20f, 6f); lineTo(20f, 12f)
                curveTo(20f, 16.8f, 16.5f, 19.8f, 12f, 21.5f)
                curveTo(7.5f, 19.8f, 4f, 16.8f, 4f, 12f); lineTo(4f, 6f); close()
                moveTo(9f, 12f); lineTo(11f, 14f); lineTo(15.5f, 9.5f)
            }
        }
    }

    val Stop: ImageVector by lazy {
        vec("Stop") {
            path(fill = stroke) {
                moveTo(6f, 6f); lineTo(18f, 6f); lineTo(18f, 18f); lineTo(6f, 18f); close()
            }
        }
    }

    val Play: ImageVector by lazy {
        vec("Play") {
            path(fill = stroke) {
                moveTo(7f, 5f); lineTo(19f, 12f); lineTo(7f, 19f); close()
            }
        }
    }

    val Refresh: ImageVector by lazy {
        vec("Refresh") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(20f, 12f); arcTo(8f, 8f, 0f, true, true, 17.5f, 6.2f)
                moveTo(20f, 4f); lineTo(20f, 9f); lineTo(15f, 9f)
            }
        }
    }

    val Key: ImageVector by lazy {
        vec("Key") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(8f, 16f); arcTo(4f, 4f, 0f, true, true, 8f, 8f); arcTo(4f, 4f, 0f, true, true, 8f, 16f)
                moveTo(12f, 12f); lineTo(21f, 12f); moveTo(18f, 12f); lineTo(18f, 16f); moveTo(21f, 12f); lineTo(21f, 15f)
            }
        }
    }

    val Search: ImageVector by lazy {
        vec("Search") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(11f, 18f); arcTo(7f, 7f, 0f, true, true, 11f, 4f); arcTo(7f, 7f, 0f, true, true, 11f, 18f)
                moveTo(16.2f, 16.2f); lineTo(21f, 21f)
            }
        }
    }

    val ExternalLink: ImageVector by lazy {
        vec("ExternalLink") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(14f, 4f); lineTo(20f, 4f); lineTo(20f, 10f)
                moveTo(10f, 14f); lineTo(20f, 4f)
                moveTo(18f, 13f); lineTo(18f, 19f); lineTo(5f, 19f); lineTo(5f, 6f); lineTo(11f, 6f)
            }
        }
    }

    val Plus: ImageVector by lazy {
        vec("Plus") {
            path(stroke = stroke, strokeLineWidth = 2f, strokeLineCap = StrokeCap.Round) {
                moveTo(12f, 5f); lineTo(12f, 19f); moveTo(5f, 12f); lineTo(19f, 12f)
            }
        }
    }

    val Trash: ImageVector by lazy {
        vec("Trash") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(4f, 7f); lineTo(20f, 7f)
                moveTo(9f, 7f); lineTo(9f, 4f); lineTo(15f, 4f); lineTo(15f, 7f)
                moveTo(6f, 7f); lineTo(7f, 20f); lineTo(17f, 20f); lineTo(18f, 7f)
            }
        }
    }

    val Bell: ImageVector by lazy {
        vec("Bell") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(18f, 16f); lineTo(6f, 16f); lineTo(7.5f, 13.5f); lineTo(7.5f, 10f)
                arcTo(4.5f, 4.5f, 0f, false, true, 16.5f, 10f); lineTo(16.5f, 13.5f); close()
                moveTo(10f, 18.5f); arcTo(2f, 2f, 0f, false, false, 14f, 18.5f)
            }
        }
    }

    val ExpandMore: ImageVector by lazy {
        vec("ExpandMore") {
            path(stroke = stroke, strokeLineWidth = 2f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(6f, 9f); lineTo(12f, 15f); lineTo(18f, 9f)
            }
        }
    }

    val Share: ImageVector by lazy {
        vec("Share") {
            path(stroke = stroke, strokeLineWidth = 1.9f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(18f, 8f); arcTo(2.5f, 2.5f, 0f, true, true, 18f, 3f); arcTo(2.5f, 2.5f, 0f, true, true, 18f, 8f)
                moveTo(6f, 14.5f); arcTo(2.5f, 2.5f, 0f, true, true, 6f, 9.5f); arcTo(2.5f, 2.5f, 0f, true, true, 6f, 14.5f)
                moveTo(18f, 21f); arcTo(2.5f, 2.5f, 0f, true, true, 18f, 16f); arcTo(2.5f, 2.5f, 0f, true, true, 18f, 21f)
                moveTo(8.2f, 10.8f); lineTo(15.8f, 6.7f)
                moveTo(8.2f, 13.2f); lineTo(15.8f, 17.3f)
            }
        }
    }

    val Check: ImageVector by lazy {
        vec("Check") {
            path(stroke = stroke, strokeLineWidth = 2.2f, strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round) {
                moveTo(4.5f, 12.5f); lineTo(9.5f, 17.5f); lineTo(19.5f, 6.5f)
            }
        }
    }
}
