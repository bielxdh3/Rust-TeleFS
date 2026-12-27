package io.github.bielxdh3.telefs

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.telefs_android_bridge.AndroidSecretStore
import uniffi.telefs_android_bridge.StoreException

private const val IV = 12
private const val ALIAS = "telefs_session"

/**
 * What the Telegram client keeps, one file per entry in [dir], each encrypted with [key] and bound
 * to its name. A file that cannot be read is a failure: "nothing there" would sign the user out.
 */
class SessionStore(private val dir: File, private val key: () -> SecretKey = ::keystoreKey) : AndroidSecretStore {
    @Synchronized
    override fun get(key: String): ByteArray? = guarded {
        val file = file(key)
        if (!file.exists()) return@guarded null
        val bytes = file.readBytes()
        cipher(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes, 0, IV)).doFinal(bytes, IV, bytes.size - IV)
    }

    @Synchronized
    override fun put(key: String, value: ByteArray) = guarded {
        dir.mkdirs()
        val cipher = cipher(Cipher.ENCRYPT_MODE, key)
        // Written aside and renamed: a crash never leaves half a session.
        val aside = File(dir, "${file(key).name}.new")
        aside.writeBytes(cipher.iv + cipher.doFinal(value))
        if (!aside.renameTo(file(key))) throw IOException("rename")
    }

    @Synchronized
    override fun remove(key: String) = guarded {
        if (!file(key).delete() && file(key).exists()) throw IOException("delete")
    }

    private fun file(name: String) = File(dir, name.toByteArray().joinToString("") { "%02x".format(it) })

    private fun cipher(mode: Int, name: String, parameters: GCMParameterSpec? = null) =
        Cipher.getInstance("AES/GCM/NoPadding").apply {
            // The Keystore makes the IV itself when encrypting.
            if (parameters == null) init(mode, key()) else init(mode, key(), parameters)
            updateAAD(name.toByteArray())
        }

    private fun <T> guarded(work: () -> T): T = try {
        work()
    } catch (_: IOException) {
        throw StoreException.Failed()
    } catch (_: GeneralSecurityException) {
        throw StoreException.Failed()
    } catch (_: RuntimeException) {
        // A file too short to hold an IV, or the Keystore itself.
        throw StoreException.Failed()
    }
}

/** The key never leaves the phone's Keystore. */
private fun keystoreKey(): SecretKey {
    val keys = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (keys.getKey(ALIAS, null) as SecretKey?)?.let { return it }
    val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .build()
    return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        .apply { init(spec) }
        .generateKey()
}
