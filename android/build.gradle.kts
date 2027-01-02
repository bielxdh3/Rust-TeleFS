// AGP 9 compiles Kotlin itself, so there is no separate Kotlin plugin.
plugins {
    id("com.android.application") version "9.5.3" apply false
    // The version of the Kotlin that AGP bundles.
    id("org.jetbrains.kotlin.plugin.compose") version "2.2.10" apply false
}
