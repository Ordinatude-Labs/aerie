// The Aerie Android application. Configured, not executed: no host in this workspace has the
// Android SDK or a JDK, so no APK has been built (ADR 0031).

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
