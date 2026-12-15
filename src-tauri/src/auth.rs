use crate::domain::Result;
const SERVICE: &str = "com.rabbiorlofsky.publisher";
const ALLOWED: &[&str] = &[
    "b2-key-id",
    "b2-application-key",
    "google-client-secret",
    "google-youtube",
    "google-drive",
    "squarespace-auth",
    "squarespace-session",
    "squarespace-crumb",
    "torah-email",
    "torah-password",
    "torah-token",
];
fn entry(name: &str) -> Result<keyring::Entry> {
    if !ALLOWED.contains(&name) {
        return Err("Unknown credential slot".into());
    }
    keyring::Entry::new(SERVICE, name).map_err(|_| "Cannot access macOS Keychain".into())
}
pub fn set(name: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        match entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err("Cannot remove Keychain credential".into()),
        }
    } else {
        entry(name)?
            .set_password(value)
            .map_err(|_| "Cannot save credential to macOS Keychain".into())
    }
}
pub fn get(name: &str) -> Result<String> {
    entry(name)?
        .get_password()
        .map_err(|_| format!("Credential {name} is missing or locked. Configure it in Settings."))
}
pub fn configured() -> Vec<String> {
    ALLOWED
        .iter()
        .filter(|name| get(name).is_ok())
        .map(|s| (*s).into())
        .collect()
}

pub trait CredentialStore: Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>>;
    fn write(&self, name: &str, value: &str) -> Result<()>;
}

pub struct Keychain;
impl CredentialStore for Keychain {
    fn read(&self, name: &str) -> Result<Option<String>> {
        match entry(name)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err("Cannot read macOS Keychain. Unlock it and try again.".into()),
        }
    }
    fn write(&self, name: &str, value: &str) -> Result<()> {
        set(name, value)
    }
}
