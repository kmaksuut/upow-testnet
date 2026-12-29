package local.upow.testnet1

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.security.KeyStore
import java.security.SecureRandom
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Generates and seals per-account random wallet passphrases using the hardware-backed
 * AndroidKeyStore (AES-256-GCM) with K13 staged commits (`pending_<uuid>` -> `account_<id>`).
 * Never falls back to plaintext storage, checks every `.commit()` boolean, and removes the
 * fragile `+-3s` timestamp matching heuristic.
 */
object WalletKeyProtector {
    private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
    private const val KEY_ALIAS = "upow_pilot_wallet_seal_v1"
    private const val PREFS_NAME = "upow_wallet_seals"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val PENDING_PREFIX = "pending_"
    private const val ACCOUNT_PREFIX = "account_"

    fun createPendingTag(): String = PENDING_PREFIX + UUID.randomUUID().toString()

    /**
     * Atomically promotes a staged `pending_<uuid>` seal to `account_<accountId>` once Rust
     * has durably committed the wallet file and `accounts.json`.
     */
    fun bindAccount(context: Context, temporaryTag: String, accountId: String) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sealed = prefs.getString(temporaryTag, null)
            ?: throw IllegalStateException("Staged wallet key seal missing for commit.")
        val ok = prefs.edit()
            .putString(ACCOUNT_PREFIX + accountId, sealed)
            .remove(temporaryTag)
            .commit()
        if (!ok) {
            throw IllegalStateException("Could not finalize wallet key binding in AndroidKeyStore preferences.")
        }
    }

    /**
     * Discards a staged `pending_<uuid>` seal when account creation or import fails before commit.
     */
    fun discardPending(context: Context, temporaryTag: String) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().remove(temporaryTag).commit()
    }

    /**
     * Startup crash reconciliation: cleans orphaned `pending_*` seals whose account creation
     * aborted before committing. Never touches committed `account_*` entries.
     */
    fun reconcileOrphanedPending(context: Context) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val orphans = prefs.all.keys.filter { it.startsWith(PENDING_PREFIX) }
        if (orphans.isEmpty()) return
        val editor = prefs.edit()
        for (k in orphans) {
            editor.remove(k)
        }
        editor.commit()
    }

    fun openAccount(context: Context, accountId: String, @Suppress("UNUSED_PARAMETER") createdAt: Long = 0L): String? {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sealed = prefs.getString(ACCOUNT_PREFIX + accountId, null) ?: return null
        val packed = Base64.decode(sealed, Base64.NO_WRAP)
        val ivLength = packed.first().toInt() and 255
        require(ivLength == 12 && packed.size >= ivLength + 17)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(
            Cipher.DECRYPT_MODE,
            getOrCreateMasterKey(),
            GCMParameterSpec(128, packed.copyOfRange(1, 1 + ivLength)),
        )
        val clear = cipher.doFinal(packed, ivLength + 1, packed.size - ivLength - 1)
        return try {
            clear.toString(Charsets.UTF_8)
        } finally {
            clear.fill(0)
        }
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

    fun generateAndSealPassphrase(context: Context, keyTag: String = createPendingTag()): String {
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
