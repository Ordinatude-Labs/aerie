//! The hub API key at rest on a phone.
//!
//! On iOS the key lives in the Keychain as a generic password item with
//! `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`, so it is not included in backups and is only
//! readable while the device is unlocked. On every other build — the Linux tests and the Android
//! package until a Keystore bridge is compiled and exercised — it falls back to `remote.key` in the
//! app data directory with mode `0600`. The fallback is named in the docs so the platform difference
//! is not hidden.

use std::path::{Path, PathBuf};

use aerie_core::Result;

/// The path of the fallback key file on non-Keychain builds.
#[must_use]
#[cfg_attr(target_os = "ios", allow(dead_code))]
pub fn fallback_path(data_dir: &Path) -> PathBuf {
    data_dir.join("remote.key")
}

/// Saves the API key in the platform key store.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the Keychain call fails or the fallback file cannot be
/// written.
pub fn store(data_dir: &Path, key: &str) -> Result<()> {
    #[cfg(target_os = "ios")]
    {
        let _ = data_dir;
        ios::store(key)
    }
    #[cfg(not(target_os = "ios"))]
    {
        fallback_store(data_dir, key)
    }
}

/// Reads the API key from the platform key store, or `None` when none is saved.
#[must_use]
pub fn load(data_dir: &Path) -> Option<String> {
    #[cfg(target_os = "ios")]
    {
        let _ = data_dir;
        ios::load()
    }
    #[cfg(not(target_os = "ios"))]
    {
        let key = std::fs::read_to_string(fallback_path(data_dir)).ok()?;
        let key = key.trim().to_owned();
        (!key.is_empty()).then_some(key)
    }
}

/// Removes the saved API key from the platform key store.
#[cfg_attr(target_os = "ios", allow(dead_code))]
pub(crate) fn delete(data_dir: &Path) {
    #[cfg(target_os = "ios")]
    {
        let _ = data_dir;
        ios::delete();
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = std::fs::remove_file(fallback_path(data_dir));
    }
}

#[cfg(not(target_os = "ios"))]
fn fallback_store(data_dir: &Path, key: &str) -> Result<()> {
    use aerie_core::AerieError;
    std::fs::create_dir_all(data_dir)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", data_dir.display())))?;
    let path = fallback_path(data_dir);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| AerieError::Storage(format!("protect {}: {e}", path.display())))?;
    }
    use std::io::Write as _;
    file.write_all(key.as_bytes())
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync {}: {e}", path.display())))?;
    Ok(())
}

#[cfg(target_os = "ios")]
mod ios {
    use std::ffi::c_void;
    use std::ptr;

    use aerie_core::{AerieError, Result};

    type CfTypeRef = *const c_void;
    type CfStringRef = *const c_void;
    type CfDataRef = *const c_void;
    type CfDictionaryRef = *const c_void;
    type CfIndex = isize;
    type OsStatus = i32;

    const SERVICE: &str = "dev.aerie.client.remote";
    const ACCOUNT: &str = "hub-api-key";
    const UTF8_ENCODING: u32 = 0x0800_0100;
    const ERR_SEC_ITEM_NOT_FOUND: OsStatus = -25300;
    const ERR_SEC_SUCCESS: OsStatus = 0;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CfTypeRef;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        fn CFStringCreateWithBytes(
            alloc: CfTypeRef,
            bytes: *const u8,
            len: CfIndex,
            encoding: u32,
            is_external: u8,
        ) -> CfStringRef;
        fn CFDataCreate(alloc: CfTypeRef, bytes: *const u8, len: CfIndex) -> CfDataRef;
        fn CFDataGetLength(data: CfDataRef) -> CfIndex;
        fn CFDataGetBytePtr(data: CfDataRef) -> *const u8;
        fn CFDictionaryCreate(
            alloc: CfTypeRef,
            keys: *const CfTypeRef,
            values: *const CfTypeRef,
            num_values: CfIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CfDictionaryRef;
        fn CFRelease(value: CfTypeRef);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecClass: CfStringRef;
        static kSecClassGenericPassword: CfStringRef;
        static kSecAttrService: CfStringRef;
        static kSecAttrAccount: CfStringRef;
        static kSecValueData: CfStringRef;
        static kSecReturnData: CfStringRef;
        static kSecMatchLimit: CfStringRef;
        static kSecMatchLimitOne: CfStringRef;
        static kSecAttrAccessible: CfStringRef;
        static kSecAttrAccessibleWhenUnlockedThisDeviceOnly: CfStringRef;
        fn SecItemAdd(attributes: CfDictionaryRef, result: *mut CfTypeRef) -> OsStatus;
        fn SecItemUpdate(query: CfDictionaryRef, attributes: CfDictionaryRef) -> OsStatus;
        fn SecItemCopyMatching(query: CfDictionaryRef, result: *mut CfTypeRef) -> OsStatus;
        fn SecItemDelete(query: CfDictionaryRef) -> OsStatus;
    }

    struct Owned(CfTypeRef);
    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: every pointer wrapped here came from a CoreFoundation Create call.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn cf_string(text: &str) -> Result<Owned> {
        // SAFETY: the pointer and length describe a live UTF-8 slice for the call.
        let ptr = unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                text.as_ptr(),
                CfIndex::try_from(text.len()).unwrap_or(CfIndex::MAX),
                UTF8_ENCODING,
                0,
            )
        };
        if ptr.is_null() {
            return Err(AerieError::Storage(
                "the Keychain item name could not be created".to_owned(),
            ));
        }
        Ok(Owned(ptr))
    }

    fn cf_data(bytes: &[u8]) -> Result<Owned> {
        // SAFETY: the pointer and length describe a live byte slice for the call.
        let ptr = unsafe {
            CFDataCreate(
                ptr::null(),
                bytes.as_ptr(),
                CfIndex::try_from(bytes.len()).unwrap_or(CfIndex::MAX),
            )
        };
        if ptr.is_null() {
            return Err(AerieError::Storage(
                "the API key could not be prepared for the Keychain".to_owned(),
            ));
        }
        Ok(Owned(ptr))
    }

    fn dictionary(entries: &[(CfTypeRef, CfTypeRef)]) -> Result<Owned> {
        let keys: Vec<CfTypeRef> = entries.iter().map(|(key, _)| *key).collect();
        let values: Vec<CfTypeRef> = entries.iter().map(|(_, value)| *value).collect();
        // SAFETY: the key and value arrays stay alive for the duration of the call, and the
        // dictionary retains its members through the type callbacks.
        let ptr = unsafe {
            CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                CfIndex::try_from(entries.len()).unwrap_or(0),
                (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
            )
        };
        if ptr.is_null() {
            return Err(AerieError::Storage(
                "the Keychain query could not be created".to_owned(),
            ));
        }
        Ok(Owned(ptr))
    }

    fn base_query(service: &Owned, account: &Owned) -> Result<Owned> {
        // SAFETY: the four static Keychain string constants are CoreFoundation strings.
        let (class, generic, attr_service, attr_account) = unsafe {
            (
                kSecClass,
                kSecClassGenericPassword,
                kSecAttrService,
                kSecAttrAccount,
            )
        };
        dictionary(&[
            (class, generic),
            (attr_service, service.0),
            (attr_account, account.0),
        ])
    }

    pub(super) fn store(key: &str) -> Result<()> {
        let service = cf_string(SERVICE)?;
        let account = cf_string(ACCOUNT)?;
        let data = cf_data(key.as_bytes())?;
        let query = base_query(&service, &account)?;
        // SAFETY: the Keychain constants are static CoreFoundation strings/values.
        let (attr_data, attr_accessible, accessible) = unsafe {
            (
                kSecValueData,
                kSecAttrAccessible,
                kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
            )
        };
        let update = dictionary(&[(attr_data, data.0)])?;
        // SAFETY: query and update are valid dictionaries.
        let mut status = unsafe { SecItemUpdate(query.0, update.0) };
        if status == ERR_SEC_ITEM_NOT_FOUND {
            // SAFETY: the Keychain constants are static CoreFoundation strings/values.
            let (class, generic, attr_service, attr_account) = unsafe {
                (
                    kSecClass,
                    kSecClassGenericPassword,
                    kSecAttrService,
                    kSecAttrAccount,
                )
            };
            let full = dictionary(&[
                (class, generic),
                (attr_service, service.0),
                (attr_account, account.0),
                (attr_data, data.0),
                (attr_accessible, accessible),
            ])?;
            // SAFETY: full is a valid add dictionary and no result pointer is needed.
            status = unsafe { SecItemAdd(full.0, ptr::null_mut()) };
        }
        if status == ERR_SEC_SUCCESS {
            Ok(())
        } else {
            Err(AerieError::Storage(format!(
                "the Keychain refused to save the API key (status {status})"
            )))
        }
    }

    pub(super) fn load() -> Option<String> {
        let service = cf_string(SERVICE).ok()?;
        let account = cf_string(ACCOUNT).ok()?;
        // SAFETY: the Keychain constants are static CoreFoundation strings/values.
        let (
            class,
            generic,
            attr_service,
            attr_account,
            return_data,
            match_limit,
            match_one,
            true_value,
        ) = unsafe {
            (
                kSecClass,
                kSecClassGenericPassword,
                kSecAttrService,
                kSecAttrAccount,
                kSecReturnData,
                kSecMatchLimit,
                kSecMatchLimitOne,
                kCFBooleanTrue,
            )
        };
        let query = dictionary(&[
            (class, generic),
            (attr_service, service.0),
            (attr_account, account.0),
            (return_data, true_value),
            (match_limit, match_one),
        ])
        .ok()?;
        let mut result: CfTypeRef = ptr::null();
        // SAFETY: query is valid; result points to a local pointer.
        let status = unsafe { SecItemCopyMatching(query.0, &mut result) };
        if status != ERR_SEC_SUCCESS || result.is_null() {
            return None;
        }
        let result = Owned(result);
        // SAFETY: a successful match with kSecReturnData is a CFData object.
        let bytes = unsafe {
            let length = CFDataGetLength(result.0);
            let pointer = CFDataGetBytePtr(result.0);
            if length < 0 || pointer.is_null() {
                return None;
            }
            std::slice::from_raw_parts(pointer, usize::try_from(length).ok()?).to_vec()
        };
        let key = String::from_utf8(bytes).ok()?;
        let key = key.trim().to_owned();
        (!key.is_empty()).then_some(key)
    }

    pub(super) fn delete() {
        let Ok(service) = cf_string(SERVICE) else {
            return;
        };
        let Ok(account) = cf_string(ACCOUNT) else {
            return;
        };
        let Ok(query) = base_query(&service, &account) else {
            return;
        };
        // SAFETY: query is a valid dictionary.
        unsafe {
            let _ = SecItemDelete(query.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_key_is_private_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        store(dir.path(), "aer_test_key").unwrap();
        #[cfg(not(target_os = "ios"))]
        assert_eq!(load(dir.path()).as_deref(), Some("aer_test_key"));
        #[cfg(all(unix, not(target_os = "ios")))]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(fallback_path(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        delete(dir.path());
        #[cfg(not(target_os = "ios"))]
        assert_eq!(load(dir.path()), None);
    }
}
