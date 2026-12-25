package io.github.bielxdh3.telefs

import java.io.File
import kotlinx.coroutines.runBlocking
import uniffi.telefs_android_bridge.BridgeException
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.LoginState
import uniffi.telefs_android_bridge.NodeKind
import uniffi.telefs_android_bridge.bridgeVersion
import uniffi.telefs_android_bridge.probeError
import uniffi.telefs_android_bridge.smokeDrive
import uniffi.telefs_android_bridge.smokeLogin

/**
 * The calls of the on-device smoke test. Built into the app only with -Psmoke, so that R8 treats
 * them as app code: a test APK could not use coroutines that R8 had removed from the app.
 */
object SmokeRun {
    // The catalog's root folder.
    private const val ROOT = 1uL

    @JvmStatic
    fun run(cacheDir: File): String {
        val version = bridgeVersion()
        check(Regex("""\d+\.\d+\.\d+.*""").matches(version)) { "bad version: $version" }
        check(errorCode { probeError() } == "not_found") { "bad error from probeError" }
        val root = File(cacheDir, "smoke-drive")
        root.deleteRecursively()
        try {
            runBlocking {
                files(root.path)
                signIn()
            }
        } finally {
            root.deleteRecursively()
        }
        return "OK bridgeVersion=$version error=not_found cancellation records suspend login"
    }

    /** Records, enums, optional fields, byte arrays, objects and suspend calls. */
    private suspend fun files(root: String) {
        smokeDrive(root).use { drive ->
            Cancellation().use { cancel ->
                val folder = drive.mkdir(ROOT, "in")
                check(folder.kind == NodeKind.FOLDER && folder.parent == ROOT) { "mkdir: $folder" }
                val id = drive.createFile(folder.id, "a").use { file ->
                    file.writeAt(0uL, "hello".toByteArray(), cancel)
                    file.truncate(4uL, cancel)
                    file.syncLocal()
                    val id = file.stat().id
                    file.closeFile()
                    id
                }
                val node = drive.stat(id)
                check(node.name == "a" && node.size == 4uL && node.kind == NodeKind.FILE) {
                    "stat: $node"
                }
                check(drive.listChildren(folder.id, 0u, 10u) == listOf(node)) { "listChildren" }
                drive.open(id).use { file ->
                    val read = String(file.readAt(1uL, 100u, cancel))
                    check(read == "ell") { "readAt: $read" }
                    cancel.cancel()
                    val code = errorCode { file.readAt(0uL, 1u, cancel) }
                    check(code == "cancelled") { "readAt after cancel: $code" }
                }
                drive.delete(id)
                check(errorCode { drive.stat(id) } == "not_found") { "stat after delete" }
            }
        }
    }

    private suspend fun signIn() {
        smokeLogin().use { login ->
            Cancellation().use { cancel ->
                check(login.state() == LoginState.LoggedOut) { "first state" }
                login.requestCode("+10000000000", cancel)
                check(login.state() == LoginState.CodeSent) { "after requestCode" }
                val state = login.submitCode("24680", cancel)
                check(state == LoginState.PasswordRequired("smoke")) { "submitCode: $state" }
                check("smoke" !in state.toString()) { "the 2FA hint is printed" }
                login.submitPassword("made-up", cancel)
                check(login.state() == LoginState.LoggedIn) { "after submitPassword" }
            }
        }
    }

    private inline fun errorCode(call: () -> Unit): String =
        try {
            call()
            "no error"
        } catch (failure: BridgeException.Failed) {
            failure.code
        }
}
