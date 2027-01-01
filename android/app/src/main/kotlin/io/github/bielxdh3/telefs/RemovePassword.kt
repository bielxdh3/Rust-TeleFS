package io.github.bielxdh3.telefs

enum class RemovalNote { Done, Wrong, OnPc, NoPassword, Gone, Newer, Unconfirmed }

class RemovePasswordModel {
    val busy = false

    fun note(drive: Int): RemovalNote? = null

    fun remove(drive: Int, password: String) = Unit
}
