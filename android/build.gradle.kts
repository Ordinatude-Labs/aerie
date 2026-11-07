// The root build file. The Android Gradle plugin is the only plugin this project needs: the
// application has no Kotlin or Java code, because the entry point is the native library that
// `android.app.NativeActivity` loads (ADR 0031).

plugins {
    id("com.android.application") version "8.7.3" apply false
}
