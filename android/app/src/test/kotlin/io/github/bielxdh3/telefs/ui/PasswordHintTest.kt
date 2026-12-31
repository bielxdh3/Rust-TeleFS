package io.github.bielxdh3.telefs.ui

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PasswordHintTest {
    @Test
    fun aHintNeverHoldsOrGivesAwayThePassword() {
        val password = "Hunter2!"
        for (bad in listOf("Hunter2!", "it is hunter2, ok?", "H U N T E R 2", "2retnuh backwards", "hunter")) {
            assertFalse(bad, hintIsSafe(password, bad))
        }
        assertFalse(hintIsSafe("!!??!!", "type !!??!! twice"))
        assertFalse(hintIsSafe(password, "x".repeat(101)))
        for (good in listOf("", "the dog's name", "usual one, plus the year", "hu")) {
            assertTrue(good, hintIsSafe(password, good))
        }
    }
}
