// The Rust function that starts the window. Verified in the iOS simulator on 2026-12-21
// (Xcode 27.3, arm64 simulator); the signed device build is still unverified (ADR 0031).

void aerie_ios_main(void);

// Platform.swift exports these symbols through @_cdecl for Rust:
//   int aerie_ios_biometric_unlock(const char *reason);  // 0 ok, 1 unavailable, 2 failed
//   int aerie_ios_pick_file(char *out, unsigned long len); // 0 path, 1 cancelled, 2 error
//   void aerie_ios_copy_text(const char *text);
