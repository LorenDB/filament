#[cfg(not(target_os = "android"))]
use keyring::v1::{Entry, Error};
#[cfg(target_os = "android")]
use std::sync::{Arc, OnceLock};

#[cfg(not(target_os = "android"))]
pub(crate) const SERVICE_NAME: &str = "filamentmail";

/// Pluggable secret storage backend for platforms without desktop `keyring`
/// (e.g. Android KeyStore-backed encrypted storage).
#[cfg(target_os = "android")]
pub trait SecretStore: Send + Sync {
    fn store(&self, key: &str, value: &str) -> anyhow::Result<()>;
    fn load(&self, key: &str) -> anyhow::Result<Option<String>>;
    fn delete(&self, key: &str) -> anyhow::Result<()>;
}

#[cfg(target_os = "android")]
static ANDROID_SECRET_STORE: OnceLock<Arc<dyn SecretStore>> = OnceLock::new();

/// Registers the Android KeyStore-backed secret store. Must be called once at
/// process startup before any account credentials are read or written.
#[cfg(target_os = "android")]
pub fn set_android_secret_store(store: Arc<dyn SecretStore>) {
    let _ = ANDROID_SECRET_STORE.set(store);
}

#[cfg(target_os = "android")]
fn android_store() -> anyhow::Result<&'static Arc<dyn SecretStore>> {
    ANDROID_SECRET_STORE
        .get()
        .ok_or_else(|| anyhow::anyhow!("Android secret store not initialized"))
}

/// Stores an account password or app password in the OS keyring
/// (Secret Service / KWallet on Linux, Keychain on macOS, Credential Manager on Windows,
/// Android KeyStore on Android).
pub fn store_password(account_id: &str, password: &str) -> anyhow::Result<()> {
    #[cfg(not(target_os = "android"))]
    {
        let entry = Entry::new(SERVICE_NAME, account_id)?;
        entry.set_password(password)?;
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        android_store()?.store(account_id, password)
    }
}

/// Loads an account password or app password from the OS keyring.
/// Returns `Ok(None)` if no credential has been stored yet.
pub fn load_password(account_id: &str) -> anyhow::Result<Option<String>> {
    #[cfg(not(target_os = "android"))]
    {
        let entry = Entry::new(SERVICE_NAME, account_id)?;
        match entry.get_password() {
            Ok(pw) => Ok(Some(pw)),
            Err(Error::NoEntry) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
    #[cfg(target_os = "android")]
    {
        android_store()?.load(account_id)
    }
}

/// Removes an account credential from the OS keyring if present.
pub fn delete_password(account_id: &str) -> anyhow::Result<()> {
    #[cfg(not(target_os = "android"))]
    {
        let entry = Entry::new(SERVICE_NAME, account_id)?;
        match entry.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
    #[cfg(target_os = "android")]
    {
        android_store()?.delete(account_id)
    }
}
