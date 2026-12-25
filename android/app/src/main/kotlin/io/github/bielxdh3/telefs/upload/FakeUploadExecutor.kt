package io.github.bielxdh3.telefs.upload

import uniffi.telefs_android_bridge.Upload

/** Invented uploads that advance by [step] bytes a second, standing in for the bridge. */
class FakeUploadExecutor(
    private val step: Long = 6_700_000,
    private val sleep: suspend (Long) -> Unit,
) : UploadExecutor {
    fun add(name: String, size: Long) {}

    override fun uploads(): List<Upload> = emptyList()

    override suspend fun runUploads(maySend: () -> Boolean) = false

    override suspend fun stopUploads() = 0L

    override fun nextUploadDue(): Long? = null

    override fun pauseAll() {}

    override fun resume(upload: Upload) {}

    override fun retryFailed() {}
}
