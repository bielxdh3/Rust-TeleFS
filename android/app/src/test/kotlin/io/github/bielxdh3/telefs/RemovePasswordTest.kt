package io.github.bielxdh3.telefs

import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.CoroutineDispatcher
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.telefs_android_bridge.AccountInfo
import uniffi.telefs_android_bridge.Cancellation
import uniffi.telefs_android_bridge.Login
import uniffi.telefs_android_bridge.NoHandle

private class Signed : Login(NoHandle) {
    override suspend fun account(cancel: Cancellation) = AccountInfo("Ana Souza", "5511987654321")
}

private class Idle : Cancellation(NoHandle) {
    override fun cancel() = Unit
    override fun close() = Unit
}

/** Holds what is sent to it until [run]. */
private class RemovalQueue : CoroutineDispatcher() {
    private val waiting = ArrayDeque<Runnable>()

    override fun dispatch(context: CoroutineContext, block: Runnable) {
        waiting += block
    }

    fun run() {
        while (waiting.isNotEmpty()) waiting.removeFirst().run()
    }
}

/** "Remove password", as the screens drive it. */
class RemovePasswordTest {
    private val repository = Removable()

    /** On the second drive, which has a password. [signedIn]: with a real sign-in behind it. */
    private fun opened(signedIn: Boolean = false): AppModel {
        val model = AppModel(repository, login = if (signedIn) Signed() else null, newCancellation = { Idle() })
        model.qrScanned()
        model.openDrive(2)
        if (repository.second.encrypted) model.unlockDrive(FakeRepository.DRIVE_PASSWORD)
        assertEquals(Screen.Main, model.state.screen)
        return model
    }

    private fun refusedWith(code: String, through: Boolean = false): AppModel {
        val model = opened()
        repository.fails = code
        repository.through = through
        model.removal.remove(2, "segredo")
        return model
    }

    private fun assertNoPassword(model: AppModel) {
        assertFalse(model.state.drive!!.encrypted)
        assertTrue(model.state.drive!!.passwordRemoved)
        assertTrue(model.state.drives.single { it.id == 2 }.passwordRemoved)
        assertFalse(model.state.drives.single { it.id == 2 }.encrypted)
    }

    private fun assertStillLocked(model: AppModel) = assertTrue(model.state.drive!!.encrypted)

    @Test
    fun removingTheCurrentPasswordLeavesTheDriveWithNone() {
        val model = opened()

        model.removal.remove(2, "segredo")

        assertEquals(listOf("segredo"), repository.removals)
        assertEquals(RemovalNote.Done, model.removal.note(2))
        assertNoPassword(model)
    }

    @Test
    fun aWrongPasswordIsSaid() {
        val model = refusedWith("bad_password")

        assertEquals(RemovalNote.Wrong, model.removal.note(2))
        assertStillLocked(model)
    }

    @Test
    fun aDriveAComputerPublishesIsSaid() {
        val model = refusedWith("read_only")

        assertEquals(RemovalNote.OnPc, model.removal.note(2))
        assertStillLocked(model)
    }

    @Test
    fun aDriveWithNoPasswordToRemoveIsSaid() {
        val model = refusedWith("wrong_state")

        assertEquals(RemovalNote.NoPassword, model.removal.note(2))
    }

    @Test
    fun aPasswordAlreadyRemovedElsewhereIsSaidAsSuch() {
        val model = refusedWith("wrong_state", through = true)

        assertEquals(RemovalNote.Gone, model.removal.note(2))
        assertNoPassword(model)
    }

    @Test
    fun aNewerDriveIsSaid() {
        val model = refusedWith("unsupported_schema")

        assertEquals(RemovalNote.Newer, model.removal.note(2))
    }

    @Test
    fun aLostAnswerThatWentThroughIsShownAsRemoved() {
        val model = refusedWith("network_timeout", through = true)

        assertTrue(repository.syncs > 0)
        assertEquals(RemovalNote.Done, model.removal.note(2))
        assertNoPassword(model)
    }

    @Test
    fun aLostAnswerThatCannotBeConfirmedIsNotToldAsNothingChanged() {
        val model = refusedWith("network_timeout")

        assertTrue(repository.syncs > 0)
        assertEquals(RemovalNote.Unconfirmed, model.removal.note(2))
        assertStillLocked(model)
    }

    @Test
    fun itCannotBeSentTwiceWhileItRuns() {
        val held = RemovalQueue()
        val model = AppModel(repository, copies = held)
        model.qrScanned()
        held.run()

        model.removal.remove(2, "segredo")
        assertTrue(model.removal.busy)
        model.removal.remove(2, "segredo")
        held.run()

        assertEquals(1, repository.removals.size)
        assertFalse(model.removal.busy)
    }

    @Test
    fun theOpenScreenFollowsARemovalFromAnotherDevice() {
        val model = opened(signedIn = true)

        repository.removed = true
        model.refreshDrive()

        assertNoPassword(model)
    }

    @Test
    fun aRemovedDriveIsNotAskedItsPassword() {
        val model = AppModel(repository)
        model.qrScanned()

        repository.removed = true
        model.openDrive(2)

        assertEquals(Screen.Main, model.state.screen)
    }

    @Test
    fun addingAPasswordToADriveRemovedElsewhereSaysItCannot() {
        repository.second = Drive(2, "Cofre")
        val model = opened(signedIn = true)
        repository.fails = "password_removed"
        repository.through = true

        model.encryptDrive("novasenha")

        assertEquals(RemovalNote.Gone, model.removal.note(2))
        assertNoPassword(model)
    }

    @Test
    fun changingThePasswordOfARemovedDriveFollowsIt() {
        val model = opened(signedIn = true)
        repository.fails = "wrong_state"
        repository.through = true

        model.changeDrivePassword("segredo", "novasenha")

        assertEquals(RemovalNote.Gone, model.removal.note(2))
        assertNoPassword(model)
    }

    @Test
    fun aRecoveryCallOnARemovedDriveFollowsIt() {
        val model = opened()
        repository.fails = "wrong_state"
        repository.through = true

        model.recovery.newKey(2, "segredo")

        assertEquals(RemovalNote.Gone, model.removal.note(2))
        assertNoPassword(model)
    }

    @Test
    fun recoveringTheRemovedPasswordOpensTheDriveWithNone() {
        val model = AppModel(repository)
        model.qrScanned()
        model.openDrive(2)
        model.recovery.read(2)
        repository.fails = "wrong_state"
        repository.through = true

        model.recovery.recover(2, "", "novasenha") {}

        assertEquals(Screen.Main, model.state.screen)
    }
}
