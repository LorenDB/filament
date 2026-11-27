use keyring::v1::{Entry, Error};

pub(crate) const SERVICE_NAME: &str = "filamentmail";

/// Stores an account password or app password in the OS keyring
/// (Secret Service / KWallet on Linux, Keychain on macOS, Credential Manager on Windows).
pub fn store_password(account_id: &str, password: &str) -> anyhow::Result<()> {
    let entry = Entry::new(SERVICE_NAME, account_id)?;
    entry.set_password(password)?;
    Ok(())
}

/// Loads an account password or app password from the OS keyring.
/// Returns `Ok(None)` if no credential has been stored yet.
pub fn load_password(account_id: &str) -> anyhow::Result<Option<String>> {
    let entry = Entry::new(SERVICE_NAME, account_id)?;
    match entry.get_password() {
        Ok(pw) => Ok(Some(pw)),
        Err(Error::NoEntry) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// Removes an account credential from the OS keyring if present.
pub fn delete_password(account_id: &str) -> anyhow::Result<()> {
    let entry = Entry::new(SERVICE_NAME, account_id)?;
    match entry.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(err) => Err(err.into()),
    }
}
