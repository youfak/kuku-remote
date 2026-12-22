package com.kukuvm.remote

import android.app.Activity
import android.content.DialogInterface
import android.content.pm.PackageManager
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import androidx.core.content.ContextCompat

/**
 * Zero-dependency Android native Biometric (Fingerprint / Face) helper (`API 29+`).
 */
object KukuBiometricBridge {

    fun isAvailable(activity: Activity): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val bm = activity.getSystemService(BiometricManager::class.java)
            if (bm != null) {
                return runCatching {
                    bm.canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_WEAK) ==
                        BiometricManager.BIOMETRIC_SUCCESS
                }.getOrDefault(false)
            }
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val bm = activity.getSystemService(BiometricManager::class.java)
            if (bm != null) {
                @Suppress("DEPRECATION")
                return runCatching {
                    bm.canAuthenticate() == BiometricManager.BIOMETRIC_SUCCESS
                }.getOrDefault(false)
            }
        }
        return activity.packageManager.hasSystemFeature(PackageManager.FEATURE_FINGERPRINT)
    }

    fun authenticate(
        activity: Activity,
        title: String,
        subtitle: String,
        cancelText: String,
        onResult: (Boolean, String?) -> Unit,
    ) {
        if (!isAvailable(activity)) {
            onResult(false, "biometric_not_available")
            return
        }
        activity.runOnUiThread {
            runCatching {
                val executor = ContextCompat.getMainExecutor(activity)
                val cancelSignal = CancellationSignal()
                val builder = BiometricPrompt.Builder(activity)
                    .setTitle(title.ifBlank { "KuKu Remote 安全解锁" })
                    .setSubtitle(subtitle.ifBlank { "请验证指纹或生物识别以解锁应用" })
                    .setNegativeButton(
                        cancelText.ifBlank { "使用密码/手势" },
                        executor,
                        DialogInterface.OnClickListener { _, _ ->
                            onResult(false, "user_canceled")
                        },
                    )
                val prompt = builder.build()
                prompt.authenticate(
                    cancelSignal,
                    executor,
                    object : BiometricPrompt.AuthenticationCallback() {
                        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) {
                            onResult(true, null)
                        }

                        override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) {
                            onResult(false, errString?.toString() ?: "biometric_error_$errorCode")
                        }

                        override fun onAuthenticationFailed() {
                            // Keep prompt open for retry until user cancels or OS locks out
                        }
                    },
                )
            }.onFailure { err ->
                onResult(false, err.message ?: "biometric_prompt_failed")
            }
        }
    }
}
