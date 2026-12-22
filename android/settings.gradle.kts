// The Aerie Android application. The debug build ran on the macOS test host on 2026-12-22; no
// host has installed or run the APK, and the release build is not executed (ADR 0031).

pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}

dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}

rootProject.name = "aerie"
include(":app")
