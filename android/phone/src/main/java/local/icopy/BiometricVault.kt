package local.icopy

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Hardware-backed Biometric Vault for Android (Fingerprint & Face Unlock).
 * Wraps ICOPY's E2EE Account Master Key (AMK) using an Android Keystore AES-256-GCM key
 * that requires user biometric authentication (`BiometricPrompt.CryptoObject`).
 */
object BiometricVault {
    private const val ANDROID_KEYSTORE = "AndroidKeyStore"
    private const val KEY_ALIAS = "icopy_e2ee_biometric_key_v1"
    private const val PREFS = "icopy_biometric_vault"
    private const val KEY_CT = "amk_ct"
    private const val KEY_IV = "amk_iv"
    private const val AUTHENTICATORS =
        BiometricManager.Authenticators.BIOMETRIC_STRONG

    fun isAvailable(context: Context): Boolean {
        val manager = BiometricManager.from(context)
        return manager.canAuthenticate(AUTHENTICATORS) == BiometricManager.BIOMETRIC_SUCCESS
    }

    fun hasStoredKey(context: Context): Boolean {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        return prefs.contains(KEY_CT) && prefs.contains(KEY_IV)
    }

    fun clear(context: Context) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().clear().apply()
        runCatching {
            val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
            if (ks.containsAlias(KEY_ALIAS)) ks.deleteEntry(KEY_ALIAS)
        }
    }

    private fun getOrCreateKey(): SecretKey {
        val ks = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }
        (ks.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }

        val keyGen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        val spec = KeyGenParameterSpec.Builder(
            KEY_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .setUserAuthenticationRequired(true)
            .setInvalidatedByBiometricEnrollment(true)
            .build()
        keyGen.init(spec)
        return keyGen.generateKey()
    }

    fun protectAmk(
        activity: FragmentActivity,
        amkBase64: String,
        title: String,
        subtitle: String,
        negativeLabel: String,
        onSuccess: () -> Unit,
        onError: (String) -> Unit,
    ) {
        val cipher = try {
            Cipher.getInstance("AES/GCM/NoPadding").apply {
                init(Cipher.ENCRYPT_MODE, getOrCreateKey())
            }
        } catch (e: Exception) {
            onError(e.message ?: "Keystore init failed")
            return
        }

        val prompt = BiometricPrompt(
            activity,
            ContextCompat.getMainExecutor(activity),
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                    try {
                        val encCipher = result.cryptoObject?.cipher ?: error("Missing cipher")
                        val ct = encCipher.doFinal(amkBase64.toByteArray(Charsets.UTF_8))
                        val iv = encCipher.iv
                        activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
                            .putString(KEY_CT, Base64.encodeToString(ct, Base64.NO_WRAP))
                            .putString(KEY_IV, Base64.encodeToString(iv, Base64.NO_WRAP))
                            .apply()
                        onSuccess()
                    } catch (e: Exception) {
                        onError(e.message ?: "Encryption failed")
                    }
                }

                override fun onAuthenticationError(code: Int, errString: CharSequence) {
                    onError(errString.toString())
                }
            }
        )

        val info = BiometricPrompt.PromptInfo.Builder()
            .setTitle(title)
            .setSubtitle(subtitle)
            .setNegativeButtonText(negativeLabel)
            .setAllowedAuthenticators(AUTHENTICATORS)
            .build()
        prompt.authenticate(info, BiometricPrompt.CryptoObject(cipher))
    }

    fun unlockAmk(
        activity: FragmentActivity,
        title: String,
        subtitle: String,
        negativeLabel: String,
        onSuccess: (String) -> Unit,
        onError: (String) -> Unit,
    ) {
        val prefs = activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val ctB64 = prefs.getString(KEY_CT, null)
        val ivB64 = prefs.getString(KEY_IV, null)
        if (ctB64 == null || ivB64 == null) {
            onError("No biometric key stored")
            return
        }

        val cipher = try {
            val iv = Base64.decode(ivB64, Base64.NO_WRAP)
            Cipher.getInstance("AES/GCM/NoPadding").apply {
                init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(128, iv))
            }
        } catch (e: Exception) {
            onError(e.message ?: "Keystore decrypt init failed")
            return
        }

        val prompt = BiometricPrompt(
            activity,
            ContextCompat.getMainExecutor(activity),
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                    try {
                        val decCipher = result.cryptoObject?.cipher ?: error("Missing cipher")
                        val pt = decCipher.doFinal(Base64.decode(ctB64, Base64.NO_WRAP))
                        onSuccess(String(pt, Charsets.UTF_8))
                    } catch (e: Exception) {
                        onError(e.message ?: "Decryption failed")
                    }
                }

                override fun onAuthenticationError(code: Int, errString: CharSequence) {
                    onError(errString.toString())
                }
            }
        )

        val info = BiometricPrompt.PromptInfo.Builder()
            .setTitle(title)
            .setSubtitle(subtitle)
            .setNegativeButtonText(negativeLabel)
            .setAllowedAuthenticators(AUTHENTICATORS)
            .build()
        prompt.authenticate(info, BiometricPrompt.CryptoObject(cipher))
    }
}
