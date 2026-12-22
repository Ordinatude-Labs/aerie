// The Android application. A debug APK was built on the macOS test host on 2026-12-22; no host
// has installed or run it, and the release build is not executed (ADR 0031).
//
// `src/main/jniLibs/<abi>/libaerie_desktop.so` is not in the repository. `cargo ndk` writes it;
// see installer/mobile/README.md for the command. That command passes `--no-default-features`,
// because the desktop's `keystore` feature links D-Bus and Android has none (ADR 0033).

plugins {
    id("com.android.application")
}

android {
    namespace = "dev.aerie.client"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.aerie.client"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.0.0"

        // The two ABIs a phone and an emulator use. A 32-bit build needs its own Rust target and
        // its own entry in this list.
        ndk {
            abiFilters += listOf("arm64-v8a", "x86_64")
        }
    }

    buildTypes {
        release {
            // R8 renames and removes code in a release build. The native activity and the Rust
            // library's JNI entry points are looked up by name, so they are kept in
            // proguard-rules.pro. Not executed: only the debug build has run (ADR 0031).
            isMinifyEnabled = true
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
    }

    // The Rust build writes the libraries here, and `android.app.NativeActivity` loads
    // `libaerie_desktop.so` by the name in the manifest.
    sourceSets["main"].jniLibs.srcDir("src/main/jniLibs")
}
