package local.upow.testnet1.qr

import android.graphics.Bitmap
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import com.google.zxing.qrcode.decoder.ErrorCorrectionLevel

object QrCodeBitmap {
    /**
     * Pure-JVM QR matrix generator (testable without Android runtime).
     * Returns a flat `size * size` BooleanArray where `true` denotes a dark module.
     */
    fun generateQrMatrix(content: String, size: Int = 512): BooleanArray {
        require(content.isNotBlank()) { "QR content cannot be blank." }
        require(size > 0) { "QR size must be positive." }
        val hints = mapOf(
            EncodeHintType.ERROR_CORRECTION to ErrorCorrectionLevel.M,
            EncodeHintType.MARGIN to 2,
            EncodeHintType.CHARACTER_SET to "UTF-8",
        )
        val matrix = QRCodeWriter().encode(content, BarcodeFormat.QR_CODE, size, size, hints)
        val out = BooleanArray(size * size)
        for (y in 0 until size) {
            val offset = y * size
            for (x in 0 until size) {
                out[offset + x] = matrix.get(x, y)
            }
        }
        return out
    }

    fun generateImageBitmap(content: String, sizePx: Int = 512): ImageBitmap {
        val bits = generateQrMatrix(content, sizePx)
        val pixels = IntArray(sizePx * sizePx) { idx ->
            if (bits[idx]) 0xFF14171C.toInt() else 0xFFFFFFFF.toInt()
        }
        val bmp = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888)
        bmp.setPixels(pixels, 0, sizePx, 0, 0, sizePx, sizePx)
        return bmp.asImageBitmap()
    }
}
