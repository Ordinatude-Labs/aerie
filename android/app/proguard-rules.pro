# R8 keeps the names the Rust side and the framework find at runtime.
#
# The window is a native activity, and the Rust library registers JNI methods whose Java names
# are derived from their class and method names. Renaming or removing either side breaks the
# app with no compile-time error, so keep both and the native method signatures.

-keep class io.slint.** { *; }
-keep class dev.aerie.client.** { *; }
-keepclasseswithmembernames class * {
    native <methods>;
}
