//! All provider credentials use the password-unlocked encrypted file.
use crate::credential_slots::ALLOWED;
use crate::{domain::Result, vault::FileVault};
use std::{
    path::PathBuf,
    sync::{Mutex, OnceLock},
};
static STORE_LOCK: OnceLock<std::fs::File> = OnceLock::new();
static VAULT: OnceLock<Mutex<FileVault>> = OnceLock::new();
pub fn initialize(path: PathBuf) -> Result<()> {
    let lock = crate::vault::lock_store(&path)?;
    STORE_LOCK
        .set(lock)
        .map_err(|_| "Credential storage already initialized")?;
    VAULT
        .set(Mutex::new(FileVault::new(path)))
        .map_err(|_| "Credential storage already initialized".into())
}
fn vault() -> Result<std::sync::MutexGuard<'static, FileVault>> {
    VAULT
        .get()
        .ok_or("Credential storage is not initialized")?
        .lock()
        .map_err(|_| "Credential storage lock failed".into())
}
fn validate(name: &str) -> Result<()> {
    if ALLOWED.contains(&name) {
        Ok(())
    } else {
        Err("Unknown credential slot".into())
    }
}
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub encrypted_file: bool,
    pub locked: bool,
}
pub fn status() -> Result<Status> {
    let v = vault()?;
    Ok(Status {
        encrypted_file: v.exists(),
        locked: !v.unlocked(),
    })
}
pub fn ready() -> bool {
    status().map(|s| !s.locked).unwrap_or(false)
}
pub fn create_file(password: &str) -> Result<()> {
    vault()?.create(password, Default::default())
}
pub fn unlock(password: &str) -> Result<()> {
    vault()?.unlock(password)
}
pub fn lock() -> Result<()> {
    vault()?.lock();
    Ok(())
}
pub fn set(name: &str, value: &str) -> Result<()> {
    validate(name)?;
    vault()?.write(name, value)
}
pub fn get(name: &str) -> Result<String> {
    validate(name)?;
    vault()?
        .read(name)?
        .ok_or_else(|| format!("Credential {name} is missing. Configure it in Settings."))
}
pub fn configured() -> Vec<String> {
    vault()
        .map(|v| {
            v.configured()
                .into_iter()
                .filter(|s| ALLOWED.contains(&s.as_str()))
                .collect()
        })
        .unwrap_or_default()
}
pub trait CredentialStore: Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>>;
    fn write(&self, name: &str, value: &str) -> Result<()>;
}
pub struct VaultStore;
impl CredentialStore for VaultStore {
    fn read(&self, name: &str) -> Result<Option<String>> {
        validate(name)?;
        vault()?.read(name)
    }
    fn write(&self, name: &str, value: &str) -> Result<()> {
        set(name, value)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_adapters_share_the_file_and_locked_storage_never_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        initialize(dir.path().join("credentials.vault.json")).unwrap();
        assert!(!ready());
        assert!(get("torah-email").is_err());
        create_file("fixture vault password").unwrap();
        set("torah-email", "fixture@example.invalid").unwrap();
        assert_eq!(
            VaultStore.read("torah-email").unwrap().as_deref(),
            Some("fixture@example.invalid")
        );
        VaultStore.write("google-drive", "fixture-token").unwrap();
        assert_eq!(get("google-drive").unwrap(), "fixture-token");
        assert!(set("unknown-slot", "value").is_err());
        lock().unwrap();
        assert!(!ready());
        assert!(get("torah-email").is_err());
        assert!(configured().is_empty());
        unlock("fixture vault password").unwrap();
        assert!(ready());
        assert_eq!(get("torah-email").unwrap(), "fixture@example.invalid");
        set("torah-email", "").unwrap();
        assert!(VaultStore.read("torah-email").unwrap().is_none());
        lock().unwrap();
    }
}
