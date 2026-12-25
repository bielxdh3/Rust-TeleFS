plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// Written by CI before Gradle runs (.github/workflows/android.yml); never committed.
val rustJniLibs = layout.buildDirectory.dir("rustJniLibs").get().asFile
val uniffiKotlin = layout.buildDirectory.dir("generated/uniffi").get().asFile

// -Psmoke adds the on-device smoke test's calls; the libraries and bindings must then have been
// built with the bridge's `smoke` feature (android/build-bridge.sh smoke). Never set for a release.
val smoke = providers.gradleProperty("smoke").isPresent

android {
    namespace = "io.github.bielxdh3.telefs"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    ndkVersion = "30.0.16248370"

    defaultConfig {
        applicationId = "io.github.bielxdh3.telefs"
        minSdk = 29
        targetSdk = 36
        versionCode = 1
        versionName = "2.0.0-dev"
        testInstrumentationRunner = "io.github.bielxdh3.telefs.Smoke"
    }

    // Pass -PtestBuildType=minified to run the instrumented smoke test against R8's output.
    testBuildType = providers.gradleProperty("testBuildType").getOrElse("debug")

    buildTypes {
        // No signingConfig: the release APKs come out unsigned.
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            if (smoke) proguardFile("proguard-smoke.pro")
        }
        // The release build with the debug key, so that it can be installed for testing.
        create("minified") {
            initWith(getByName("release"))
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    splits {
        abi {
            isEnable = true
            reset()
            include("armeabi-v7a", "arm64-v8a")
            isUniversalApk = false
        }
    }

    buildFeatures {
        compose = true
    }

    // The screen tests run on the JVM (Robolectric) and need the app's strings.
    testOptions {
        unitTests.isIncludeAndroidResources = true
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

androidComponents {
    onVariants { variant ->
        variant.sources.jniLibs?.addStaticSourceDirectory(rustJniLibs.path)
        variant.sources.kotlin?.addStaticSourceDirectory(uniffiKotlin.path)
        if (smoke) variant.sources.kotlin?.addStaticSourceDirectory(file("src/smoke/kotlin").path)
    }
}

dependencies {
    // Kept to releases built for compileSdk 36 and readable by the Kotlin that AGP ships.
    implementation(platform("androidx.compose:compose-bom:2025.12.00"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.activity:activity-compose:1.12.2")
    // FileProvider, for sharing.
    implementation("androidx.core:core:1.16.0")
    // For the @RequiresApi the generated bindings carry.
    implementation("androidx.annotation:annotation:1.11.0")
    implementation("net.java.dev.jna:jna:5.19.1@aar")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.11.0")

    testImplementation("junit:junit:4.13.2")
    // The jar, unlike the aar, carries JNA's native part for the machine that runs the unit tests.
    testImplementation("net.java.dev.jna:jna:5.19.1")
    testImplementation(platform("androidx.compose:compose-bom:2025.12.00"))
    testImplementation("androidx.compose.ui:ui-test-junit4")
    testImplementation("org.robolectric:robolectric:4.16.1")
    // The empty activity the screen tests are drawn in: debug builds only, never a release.
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}

tasks.withType<Test>().configureEach {
    // The host build of the bridge, so that unit tests call the real Rust code.
    systemProperty("jna.library.path", rootDir.resolve("../target/debug").absolutePath)
    // So that the CI log says what a failed assertion saw.
    testLogging.exceptionFormat = org.gradle.api.tasks.testing.logging.TestExceptionFormat.FULL
}
