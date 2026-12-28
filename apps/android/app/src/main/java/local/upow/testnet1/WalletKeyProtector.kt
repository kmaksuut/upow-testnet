package local.upow.testnet1

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

/**
 * Generates and seals per-account random wallet passphrases using the hardware-backed
 * AndroidKeyStore (AES-256-GCM). Never falls back to plaintext storage.
 */
object WalletKeyProtector {
    private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
    private const val KEY_ALIAS = "upow_pilot_wallet_seal_v1"
    private const val PREFS_NAME = "upow_wallet_seals"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"

    fun bindAccount(context: Context, temporaryTag: String, accountId: String) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sealed = prefs.getString(temporaryTag, null) ?: return
        prefs.edit().putString("account_" + accountId, sealed).remove(temporaryTag).commit()
    }

    fun openAccount(context: Context, accountId: String, createdAt: Long): String? {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val legacy = prefs.all.keys.filter { key ->
            key.startsWith("acct_") && key.substringAfter("acct_").toLongOrNull()?.let {
                kotlin.math.abs(it / 1000 - createdAt) <= 3
            } == true
        }.singleOrNull()
        val sealed = prefs.getString("account_" + accountId, null)
            ?: legacy?.let { prefs.getString(it, null) } ?: return null
        val packed = Base64.decode(sealed, Base64.NO_WRAP)
        val ivLength = packed.first().toInt() and 255
        require(ivLength == 12 && packed.size >= ivLength + 17)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(
            Cipher.DECRYPT_MODE, getOrCreateMasterKey(),
            javax.crypto.spec.GCMParameterSpec(128, packed.copyOfRange(1, 1 + ivLength)),
        )
        val clear = cipher.doFinal(packed, ivLength + 1, packed.size - ivLength - 1)
        return try { clear.toString(Charsets.UTF_8) } finally { clear.fill(0) }
    }

    private fun getOrCreateMasterKey(): SecretKey {
        val ks = KeyStore.getInstance(KEYSTORE_PROVIDER).apply { load(null) }
        val existing = ks.getKey(KEY_ALIAS, null) as? SecretKey
        if (existing != null) return existing

        val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE_PROVIDER)
        val spec = KeyGenParameterSpec.Builder(
            KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        gen.init(spec)
        return gen.generateKey()
    }

    /**
     * Creates a fresh 32-byte CSPRNG passphrase (64 hex chars), seals it inside AndroidKeyStore
     * AES-GCM storage under `keyTag`, and returns the passphrase solely in memory for immediate
     * keystore creation in Rust.
     */
    fun generateAndSealPassphrase(context: Context, keyTag: String): String {
        val secretKey = try {
            getOrCreateMasterKey()
        } catch (e: Throwable) {
            throw IllegalStateException(
                "Android Keystore unavailable (${e.javaClass.simpleName}). Enter a password with at least 8 characters.",
                e,
            )
        }

        val raw = ByteArray(32)
        SecureRandom().nextBytes(raw)
        val pass = raw.joinToString("") { "%02x".format(it) }

        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, secretKey)
        val iv = cipher.iv
        val ct = cipher.doFinal(pass.toByteArray(Charsets.UTF_8))
        val packed = ByteArray(1 + iv.size + ct.size)
        packed[0] = iv.size.toByte()
        System.arraycopy(iv, 0, packed, 1, iv.size)
        System.arraycopy(ct, 0, packed, 1 + iv.size, ct.size)

        val encoded = Base64.encodeToString(packed, Base64.NO_WRAP)
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        if (!prefs.edit().putString(keyTag, encoded).commit()) {
            throw IllegalStateException("Could not save protected password. Enter a password manually.")
        }
        return pass
    }
}
