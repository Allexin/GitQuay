//! Cross-platform OS keyring wrapper for storing secrets without plaintext on disk.
//!
//! Uses the `keyring` crate (Windows Credential Manager, macOS Keychain, Linux Secret Service)
//! behind a [`SecretStore`] trait, alongside an [`InMemorySecretStore`] for deterministic unit
//! testing.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::AppError;

/// Default OS keyring service namespace for GitQuay credentials.
pub const DEFAULT_KEYRING_SERVICE: &str = "GitQuay";

/// Abstraction over a secure secret store (OS keyring in production, in-memory in tests).
pub trait SecretStore: Send + Sync {
    /// Stores or overwrites a secret for `(service, account)`.
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), AppError>;

    /// Retrieves a secret for `(service, account)`, returning `Ok(None)` if no entry exists.
    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, AppError>;

    /// Deletes a secret for `(service, account)`.
    /// Returns `Ok(true)` if an entry was removed, or `Ok(false)` if no entry existed.
    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, AppError>;
}

/// Validates keyring service and account identifiers without logging any secret values.
fn validate_key_parts(service: &str, account: &str, stage: &str) -> Result<(), AppError> {
    if service.trim().is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Keyring service name must not be empty.",
        ));
    }
    if account.trim().is_empty() {
        return Err(AppError::invalid_input(
            stage,
            "Keyring account name must not be empty.",
        ));
    }
    Ok(())
}

/// Encodes arbitrary bytes into a lowercase hexadecimal string (`0-9a-f`).
#[cfg(any(test, target_os = "windows"))]
fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Builds a collision-free, case-preserving, app-scoped Windows Credential Manager target name.
///
/// Windows Credential Manager compares `TargetName` case-insensitively and `keyring::Entry::new`
/// joins `"{account}.{service}"`, which collides on both delimiter boundaries (`("b.c", "a")` vs
/// `("c", "a.b")`) and case-only differences (`"Alice"` vs `"alice"`). Encoding both UTF-8 byte
/// slices into lowercase hex (`0-9a-f`) separated by `:` guarantees a single-case, NUL-free,
/// injective target name for all possible `(service, account)` pairs.
#[cfg(any(test, target_os = "windows"))]
pub(crate) fn format_windows_keyring_target(service: &str, account: &str) -> String {
    format!(
        "gitquay:v1:{}:{}",
        encode_lower_hex(service.as_bytes()),
        encode_lower_hex(account.as_bytes()),
    )
}

/// Backend-specific entry construction parameters.
///
/// - On Windows: uses `Entry::new_with_target` with a collision-free hex-encoded target so
///   Windows Credential Manager cannot alias delimiter-containing or case-only pairs.
/// - On macOS & Linux: uses `Entry::new` (default login keychain on macOS; default Secret
///   Service collection on Linux) because `new_with_target` is interpreted as a keychain domain
///   on macOS and a separate collection name on Linux.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EntryTargetStrategy {
    WindowsCustomTarget(String),
    DefaultStore,
}

#[cfg(any(test, target_os = "windows"))]
fn entry_strategy_windows(service: &str, account: &str) -> EntryTargetStrategy {
    EntryTargetStrategy::WindowsCustomTarget(format_windows_keyring_target(service, account))
}

#[cfg(any(test, not(target_os = "windows")))]
fn entry_strategy_unix() -> EntryTargetStrategy {
    EntryTargetStrategy::DefaultStore
}

fn active_entry_strategy(service: &str, account: &str) -> EntryTargetStrategy {
    #[cfg(target_os = "windows")]
    {
        entry_strategy_windows(service, account)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (service, account);
        entry_strategy_unix()
    }
}

/// Production [`SecretStore`] backed by the operating system's native persistent credential manager
/// (Windows Credential Manager, macOS Keychain, or Linux Secret Service).
#[derive(Debug, Default, Clone, Copy)]
pub struct OsKeyringStore;

impl OsKeyringStore {
    fn open_entry(service: &str, account: &str, stage: &str) -> Result<keyring::Entry, AppError> {
        validate_key_parts(service, account, stage)?;
        let entry_result = match active_entry_strategy(service, account) {
            EntryTargetStrategy::WindowsCustomTarget(target) => {
                keyring::Entry::new_with_target(&target, service, account)
            }
            EntryTargetStrategy::DefaultStore => keyring::Entry::new(service, account),
        };
        entry_result.map_err(|err| {
            AppError::keyring(
                stage,
                format!("Failed to initialize OS keyring entry for '{service}/{account}': {err}"),
            )
        })
    }

    /// Returns the persistence guarantee of the active compiled OS keyring backend.
    pub fn backend_persistence() -> keyring::credential::CredentialPersistence {
        keyring::default::default_credential_builder().persistence()
    }
}

impl SecretStore for OsKeyringStore {
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), AppError> {
        let entry = Self::open_entry(service, account, "keyring.set")?;
        entry.set_password(secret).map_err(|err| {
            // Never include `secret` in the error message.
            AppError::keyring(
                "keyring.set",
                format!("Failed to store secret in OS keyring for '{service}/{account}': {err}"),
            )
        })
    }

    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, AppError> {
        let entry = Self::open_entry(service, account, "keyring.get")?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(AppError::keyring(
                "keyring.get",
                format!("Failed to read secret from OS keyring for '{service}/{account}': {err}"),
            )),
        }
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, AppError> {
        let entry = Self::open_entry(service, account, "keyring.delete")?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(err) => Err(AppError::keyring(
                "keyring.delete",
                format!(
                    "Failed to delete secret from OS keyring for '{service}/{account}': {err}"
                ),
            )),
        }
    }
}

type SecretMap = HashMap<(String, String), String>;

/// Thread-safe in-memory [`SecretStore`] for deterministic unit tests.
///
/// Never writes secrets to disk and never touches the host OS credential manager.
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    entries: Mutex<SecretMap>,
}

impl InMemorySecretStore {
    /// Creates an empty in-memory secret store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_entries(&self, stage: &str) -> Result<std::sync::MutexGuard<'_, SecretMap>, AppError> {
        self.entries.lock().map_err(|_| {
            AppError::internal(stage, "In-memory secret store lock was poisoned.")
        })
    }
}

impl SecretStore for InMemorySecretStore {
    fn set_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), AppError> {
        validate_key_parts(service, account, "keyring.set")?;
        let mut map = self.lock_entries("keyring.set")?;
        map.insert((service.to_string(), account.to_string()), secret.to_string());
        Ok(())
    }

    fn get_secret(&self, service: &str, account: &str) -> Result<Option<String>, AppError> {
        validate_key_parts(service, account, "keyring.get")?;
        let map = self.lock_entries("keyring.get")?;
        Ok(map
            .get(&(service.to_string(), account.to_string()))
            .cloned())
    }

    fn delete_secret(&self, service: &str, account: &str) -> Result<bool, AppError> {
        validate_key_parts(service, account, "keyring.delete")?;
        let mut map = self.lock_entries("keyring.delete")?;
        Ok(map
            .remove(&(service.to_string(), account.to_string()))
            .is_some())
    }
}

/// Scoped convenience wrapper around a [`SecretStore`] bound to a single service name.
#[derive(Debug)]
pub struct SecretManager<S: SecretStore = OsKeyringStore> {
    service: String,
    store: S,
}

impl SecretManager<OsKeyringStore> {
    /// Creates a [`SecretManager`] backed by the native OS keyring under [`DEFAULT_KEYRING_SERVICE`].
    pub fn os_default() -> Self {
        Self::new(DEFAULT_KEYRING_SERVICE, OsKeyringStore)
    }
}

impl<S: SecretStore> SecretManager<S> {
    /// Creates a [`SecretManager`] for the given service name and backing [`SecretStore`].
    pub fn new(service: impl Into<String>, store: S) -> Self {
        Self {
            service: service.into(),
            store,
        }
    }

    /// Stores a secret under `account`.
    pub fn set(&self, account: &str, secret: &str) -> Result<(), AppError> {
        self.store.set_secret(&self.service, account, secret)
    }

    /// Retrieves a secret stored under `account`, or `None` if absent.
    pub fn get(&self, account: &str) -> Result<Option<String>, AppError> {
        self.store.get_secret(&self.service, account)
    }

    /// Deletes a secret stored under `account`. Returns `true` if it existed.
    pub fn delete(&self, account: &str) -> Result<bool, AppError> {
        self.store.delete_secret(&self.service, account)
    }

    /// Formats a deterministic account key for a per-project task-tracker secret.
    pub fn tracker_secret_account(project_id: &str, key: &str) -> String {
        format!("project:{project_id}:tracker:{key}")
    }

    /// Formats a deterministic account key for a per-project proxy password.
    pub fn proxy_password_account(project_id: &str) -> String {
        format!("project:{project_id}:proxy:password")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCategory;
    use keyring::credential::CredentialPersistence;

    #[test]
    fn os_keyring_backend_is_persistent_until_delete() {
        assert!(
            matches!(
                OsKeyringStore::backend_persistence(),
                CredentialPersistence::UntilDelete
            ),
            "production OS keyring backend must persist credentials across reboots"
        );
    }

    #[test]
    fn backend_entry_strategy_matches_platform_requirements() {
        // Windows uses a custom hex-encoded target to avoid WinCred collisions.
        match entry_strategy_windows("GitQuay", "alice") {
            EntryTargetStrategy::WindowsCustomTarget(target) => {
                assert!(target.starts_with("gitquay:v1:"));
            }
            EntryTargetStrategy::DefaultStore => {
                panic!("Windows must use WindowsCustomTarget");
            }
        }

        // Unix (macOS Keychain & Linux Secret Service) uses the default store without a custom target.
        assert_eq!(entry_strategy_unix(), EntryTargetStrategy::DefaultStore);

        // Active strategy matches compile target.
        #[cfg(target_os = "windows")]
        assert!(matches!(
            active_entry_strategy("GitQuay", "alice"),
            EntryTargetStrategy::WindowsCustomTarget(_)
        ));
        #[cfg(not(target_os = "windows"))]
        assert_eq!(
            active_entry_strategy("GitQuay", "alice"),
            EntryTargetStrategy::DefaultStore
        );
    }

    #[test]
    fn windows_keyring_targets_are_collision_free_for_delimiters_and_case_only_differences() {
        // Delimiter-containing identifiers must never collide.
        let t1 = format_windows_keyring_target("b.c", "a");
        let t2 = format_windows_keyring_target("c", "a.b");
        assert_ne!(t1.to_ascii_lowercase(), t2.to_ascii_lowercase());

        let t3 = format_windows_keyring_target("a:b", "c");
        let t4 = format_windows_keyring_target("a", "b:c");
        assert_ne!(t3.to_ascii_lowercase(), t4.to_ascii_lowercase());

        // Case-only differences must remain distinct even under Windows case-insensitive comparison.
        let upper = format_windows_keyring_target("GitQuay", "Alice");
        let lower = format_windows_keyring_target("GitQuay", "alice");
        assert_ne!(upper.to_ascii_lowercase(), lower.to_ascii_lowercase());
        assert_eq!(upper, upper.to_ascii_lowercase());
        assert_eq!(lower, lower.to_ascii_lowercase());
        assert!(!upper.contains('\0'));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_os_keyring_entries_use_distinct_case_insensitive_targets() {
        let e1 = OsKeyringStore::open_entry("b.c", "a", "keyring.test")
            .expect("entry 1 should construct");
        let e2 = OsKeyringStore::open_entry("c", "a.b", "keyring.test")
            .expect("entry 2 should construct");
        assert_ne!(
            format!("{e1:?}").to_ascii_lowercase(),
            format!("{e2:?}").to_ascii_lowercase()
        );

        let e_upper = OsKeyringStore::open_entry("GitQuay", "Alice", "keyring.test")
            .expect("upper-case entry should construct");
        let e_lower = OsKeyringStore::open_entry("GitQuay", "alice", "keyring.test")
            .expect("lower-case entry should construct");
        assert_ne!(
            format!("{e_upper:?}").to_ascii_lowercase(),
            format!("{e_lower:?}").to_ascii_lowercase()
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn unix_os_keyring_entries_construct_in_default_store() {
        OsKeyringStore::open_entry("b.c", "a", "keyring.test")
            .expect("unix entry 1 should construct in default store");
        OsKeyringStore::open_entry("c", "a.b", "keyring.test")
            .expect("unix entry 2 should construct in default store");
        OsKeyringStore::open_entry("GitQuay", "Alice", "keyring.test")
            .expect("unix upper-case entry should construct in default store");
        OsKeyringStore::open_entry("GitQuay", "alice", "keyring.test")
            .expect("unix lower-case entry should construct in default store");
    }

    #[test]
    fn in_memory_store_round_trips_overwrites_and_deletes() {
        let store = InMemorySecretStore::new();

        assert_eq!(
            store
                .get_secret("GitQuay", "jira-token")
                .expect("get on missing key should succeed"),
            None
        );
        assert!(
            !store
                .delete_secret("GitQuay", "jira-token")
                .expect("delete on missing key should return false")
        );

        store
            .set_secret("GitQuay", "jira-token", "initial-secret")
            .expect("set should succeed");
        assert_eq!(
            store
                .get_secret("GitQuay", "jira-token")
                .expect("get should succeed")
                .as_deref(),
            Some("initial-secret")
        );

        store
            .set_secret("GitQuay", "jira-token", "rotated-secret")
            .expect("overwrite should succeed");
        assert_eq!(
            store
                .get_secret("GitQuay", "jira-token")
                .expect("get after overwrite should succeed")
                .as_deref(),
            Some("rotated-secret")
        );

        assert!(
            store
                .delete_secret("GitQuay", "jira-token")
                .expect("delete should return true")
        );
        assert_eq!(
            store
                .get_secret("GitQuay", "jira-token")
                .expect("get after delete should return None"),
            None
        );
    }

    #[test]
    fn store_isolates_services_and_accounts_including_delimiters_and_case() {
        let store = InMemorySecretStore::new();
        store.set_secret("b.c", "a", "secret-1").unwrap();
        store.set_secret("c", "a.b", "secret-2").unwrap();
        store.set_secret("GitQuay", "Alice", "secret-upper").unwrap();
        store.set_secret("GitQuay", "alice", "secret-lower").unwrap();

        assert_eq!(
            store.get_secret("b.c", "a").unwrap().as_deref(),
            Some("secret-1")
        );
        assert_eq!(
            store.get_secret("c", "a.b").unwrap().as_deref(),
            Some("secret-2")
        );
        assert_eq!(
            store.get_secret("GitQuay", "Alice").unwrap().as_deref(),
            Some("secret-upper")
        );
        assert_eq!(
            store.get_secret("GitQuay", "alice").unwrap().as_deref(),
            Some("secret-lower")
        );
        assert!(store.delete_secret("b.c", "a").unwrap());
        assert_eq!(
            store.get_secret("c", "a.b").unwrap().as_deref(),
            Some("secret-2")
        );
    }

    #[test]
    fn rejects_empty_service_or_account_without_leaking_secret() {
        let store = InMemorySecretStore::new();
        let err = store
            .set_secret("", "acct", "ultra-secret-value")
            .expect_err("empty service should fail");
        assert_eq!(err.category, ErrorCategory::InvalidInput);
        assert!(!err.message.contains("ultra-secret-value"));

        let err2 = store
            .get_secret("GitQuay", "   ")
            .expect_err("blank account should fail");
        assert_eq!(err2.category, ErrorCategory::InvalidInput);
    }

    #[test]
    fn secret_manager_scopes_accounts_cleanly() {
        let manager = SecretManager::new(DEFAULT_KEYRING_SERVICE, InMemorySecretStore::new());
        let account =
            SecretManager::<InMemorySecretStore>::tracker_secret_account("proj-1", "apiToken");
        assert_eq!(account, "project:proj-1:tracker:apiToken");

        manager.set(&account, "tok-123").expect("set should succeed");
        assert_eq!(manager.get(&account).unwrap().as_deref(), Some("tok-123"));
        assert!(manager.delete(&account).unwrap());
        assert_eq!(manager.get(&account).unwrap(), None);
    }
}
