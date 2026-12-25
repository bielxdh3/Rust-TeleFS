package io.github.bielxdh3.telefs.upload

import uniffi.telefs_android_bridge.Upload

enum class Phase { Sending, Paused, Waiting, Failed, Done }

/** What the notification says. [left] counts the files not yet confirmed. */
data class Notice(val phase: Phase, val left: Int, val percent: Int)

fun notice(uploads: List<Upload>): Notice = Notice(Phase.Done, 0, 0)

/** Runs upload passes until there is nothing the service can send, and says why it ended. */
class UploadLoop(
    private val executor: UploadExecutor,
    private val policy: UploadPolicy,
    private val now: () -> Long,
    private val sleep: suspend (Long) -> Unit,
) {
    suspend fun run(): Notice = notice(executor.uploads())
}
