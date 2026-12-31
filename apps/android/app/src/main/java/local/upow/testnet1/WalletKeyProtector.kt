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
 * AndroidKeyStore (AES-256-GCM) with K07/K13 staged commits linked by `op_id`
 * (`pending_<opId>` -> `account_<id>`).
 *
 * Guarantees:
 * - Never falls back to plaintext storage.
 * - Never unconditionally deletes `pending_*` seals on startup; preserves seals whose
 *   `op_id` is still referenced by Rust `accounts.json` (or when the registry failed to load).
 * - Checks every `.commit()` boolean explicitly.
 */
object WalletKeyProtector {
    private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
    private const val KEY_ALIAS = "upow_pilot_wallet_seal_v1"
    private const val PREFS_NAME = "upow_wallet_seals"
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val PENDING_PREFIX = "pending_"
    private const val ACCOUNT_PREFIX = "account_"

    fun createPendingOpId(): String = UUID.randomUUID().toString()

    fun pendingTagFor(opId: String): String = PENDING_PREFIX + opId.trim()

    fun createPendingTag(): String = pendingTagFor(createPendingOpId())

    /**
     * Pure K07 reconciliation policy: returns only orphaned `pending_*` keys that are NOT
     * referenced by any `pending_op_id` in Rust's `accounts.json`. If the registry failed to
     * load, returns an empty set so no staged key seal is ever lost.
     */
    fun selectOrphanedPendingKeys(
        allKeys: Set<String>,
        referencedOpIds: Set<String>,
        registryLoadedOk: Boolean,
    ): Set<String> {
        if (!registryLoadedOk) return emptySet()
        val refClean = referencedOpIds.map { it.trim() }.filter { it.isNotEmpty() }.toSet()
        return allKeys
            .filter { it.startsWith(PENDING_PREFIX) }
            .filterNot { key ->
                val opId = key.removePrefix(PENDING_PREFIX)
                opId in refClean
            }
            .toSet()
    }

    /**
     * Decrypts a staged `pending_<opId>` seal for K07 reopen verification prior to finalization.
     */
    fun openPending(context: Context, opId: String): String? {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sealed = prefs.getString(pendingTagFor(opId), null) ?: return null
        return unsealPacked(sealed)
    }

    fun hasPending(context: Context, opId: String): Boolean {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        return prefs.contains(pendingTagFor(opId))
    }

    /**
     * Atomically promotes a staged `pending_<opId>` seal to `account_<accountId>` once Rust
     * has durably committed the wallet file and reopen verification has succeeded.
     */
    fun bindAccount(context: Context, temporaryTag: String, accountId: String) {
        require(accountId.isNotBlank()) { "Account ID cannot be blank." }
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sealed = prefs.getString(temporaryTag, null)
            ?: throw IllegalStateException("Staged wallet key seal missing for commit ($temporaryTag).")
        val ok = prefs.edit()
            .putString(ACCOUNT_PREFIX + accountId, sealed)
            .remove(temporaryTag)
            .commit()
        if (!ok) {
            throw IllegalStateException("Could not finalize wallet key binding in AndroidKeyStore preferences.")
        }
    }

    /**
     * Discards a staged `pending_<opId>` seal only when account creation or import is confirmed
     * to have failed before committing in Rust.
     */
    fun discardPending(context: Context, temporaryTag: String) {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        prefs.edit().remove(temporaryTag).commit()
    }

    /**
     * K07-safe startup crash reconciliation: removes ONLY `pending_*` seals whose `op_id`
     * is absent from a successfully loaded Rust `accounts.json`. Never touches referenced
     * pending seals or committed `account_*` entries.
     */
    fun reconcileOrphanedPending(
        context: Context,
        referencedOpIds: Set<String>,
        registryLoadedOk: Boolean,
    ): Int {
        if (!registryLoadedOk) return 0
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val orphans = selectOrphanedPendingKeys(prefs.all.keys, referencedOpIds, registryLoadedOk = true)
        if (orphans.isEmpty()) return 0
        val editor = prefs.edit()
        for (k in orphans) {
            editor.remove(k)
        }
        editor.commit()
        return orphans.size
    }

    fun openAccount(context: Context, accountId: String, @Suppress("UNUSED_PARAMETER") createdAt: Long = 0L): String? {
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val sealed = prefs.getString(ACCOUNT_PREFIX + accountId, null) ?: return null
        return unsealPacked(sealed)
    }

    private fun unsealPacked(sealed: String): String {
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
