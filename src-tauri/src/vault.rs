//! Password-unlocked, authenticated credential file. No plaintext credentials reach disk.
use crate::domain::Result;
use aes_gcm::{
    aead::{rand_core::RngCore, Aead, AeadCore, KeyInit, OsRng, Payload},
    Aes256Gcm, Nonce,
};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};
use zeroize::{Zeroize, Zeroizing};
const AAD: &[u8] = b"OrlofskyPublisher credential vault v1;Argon2id m65536 t3 p1;AES256GCM";
#[derive(Serialize, Deserialize)]
struct Envelope {
    version: u32,
    salt: [u8; 16],
    nonce: [u8; 12],
    ciphertext: Vec<u8>,
}
struct OpenVault {
    key: Zeroizing<[u8; 32]>,
    salt: [u8; 16],
    secrets: BTreeMap<String, String>,
}
impl Drop for OpenVault {
    fn drop(&mut self) {
        for value in self.secrets.values_mut() {
            value.zeroize();
        }
    }
}
pub struct FileVault {
    path: PathBuf,
    open: Option<OpenVault>,
    enabled: bool,
}
/// Held for the whole process lifetime; prevents the app instances from
/// overwriting each other's read/modify/write snapshots.
pub fn lock_store(path: &Path) -> Result<std::fs::File> {
    let parent = path.parent().ok_or("Invalid vault path")?;
    std::fs::create_dir_all(parent).map_err(|_| "Cannot create credential directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| "Cannot protect credential directory")?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(parent.join("credentials.lock"))
        .map_err(|_| "Cannot open credential storage lock")?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|_| {
        "Credential storage is in use. Quit other instances of the desktop app, then try again."
    })?;
    Ok(file)
}
impl FileVault {
    pub fn new(path: PathBuf) -> Self {
        Self {
            enabled: path.exists(),
            path,
            open: None,
        }
    }
    pub fn exists(&self) -> bool {
        self.enabled
    }
    pub fn unlocked(&self) -> bool {
        self.open.is_some()
    }
    pub fn lock(&mut self) {
        self.open = None;
    }
    pub fn create(&mut self, password: &str, secrets: BTreeMap<String, String>) -> Result<()> {
        if self.exists() {
            return Err("An encrypted vault already exists. Unlock it instead.".into());
        }
        if password.chars().count() < 12 {
            return Err("Use a vault password of at least 12 characters.".into());
        }
        let mut salt = [0; 16];
        OsRng.fill_bytes(&mut salt);
        let candidate = OpenVault {
            key: derive_key(password, &salt)?,
            salt,
            secrets,
        };
        persist(&self.path, &candidate, true)?;
        self.open = Some(candidate);
        self.enabled = true;
        Ok(())
    }
    pub fn unlock(&mut self, password: &str) -> Result<()> {
        if self.open.is_some() {
            return Ok(());
        }
        let size = std::fs::metadata(&self.path)
            .map_err(|_| "Cannot read the encrypted vault")?
            .len();
        if size > 4 * 1024 * 1024 {
            return Err("Encrypted vault is too large or invalid".into());
        }
        let bytes = std::fs::read(&self.path).map_err(|_| "Cannot read the encrypted vault")?;
        let envelope: Envelope =
            serde_json::from_slice(&bytes).map_err(|_| "Encrypted vault is invalid")?;
        if envelope.version != 1 {
            return Err("Unsupported encrypted vault version".into());
        }
        let key = derive_key(password, &envelope.salt)?;
        let cipher = Aes256Gcm::new_from_slice(key.as_ref())
            .map_err(|_| "Cannot initialize vault encryption")?;
        let plaintext = Zeroizing::new(
            cipher
                .decrypt(
                    Nonce::from_slice(&envelope.nonce),
                    Payload {
                        msg: &envelope.ciphertext,
                        aad: AAD,
                    },
                )
                .map_err(|_| "Incorrect vault password or damaged encrypted vault")?,
        );
        let secrets =
            serde_json::from_slice(&plaintext).map_err(|_| "Invalid encrypted vault contents")?;
        self.open = Some(OpenVault {
            key,
            salt: envelope.salt,
            secrets,
        });
        Ok(())
    }
    pub fn read(&self, name: &str) -> Result<Option<String>> {
        let open = self
            .open
            .as_ref()
            .ok_or("Credential vault is locked. Unlock it in Settings.")?;
        Ok(open.secrets.get(name).cloned())
    }
    pub fn configured(&self) -> Vec<String> {
        self.open
            .as_ref()
            .map(|v| v.secrets.keys().cloned().collect())
            .unwrap_or_default()
    }
    pub fn write(&mut self, name: &str, value: &str) -> Result<()> {
        let open = self
            .open
            .as_ref()
            .ok_or("Credential vault is locked. Unlock it in Settings.")?;
        let mut candidate = OpenVault {
            key: open.key.clone(),
            salt: open.salt,
            secrets: open.secrets.clone(),
        };
        if let Some(mut old) = candidate.secrets.remove(name) {
            old.zeroize();
        }
        if !value.is_empty() {
            candidate.secrets.insert(name.into(), value.into());
        }
        persist(&self.path, &candidate, false)?;
        self.open = Some(candidate);
        Ok(())
    }
}
fn derive_key(password: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>> {
    let params = Params::new(65536, 3, 1, Some(32)).map_err(|_| "Invalid vault key parameters")?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, key.as_mut())
        .map_err(|_| "Cannot derive the vault key")?;
    Ok(key)
}
fn persist(path: &Path, open: &OpenVault, create: bool) -> Result<()> {
    let parent = path.parent().ok_or("Invalid vault location")?;
    std::fs::create_dir_all(parent).map_err(|_| "Cannot create vault directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
            .map_err(|_| "Cannot protect vault directory")?;
    }
    let plaintext =
        Zeroizing::new(serde_json::to_vec(&open.secrets).map_err(|_| "Cannot encode credentials")?);
    let cipher = Aes256Gcm::new_from_slice(open.key.as_ref())
        .map_err(|_| "Cannot initialize vault encryption")?;
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: &plaintext,
                aad: AAD,
            },
        )
        .map_err(|_| "Cannot encrypt credentials")?;
    let bytes = serde_json::to_vec(&Envelope {
        version: 1,
        salt: open.salt,
        nonce: nonce.into(),
        ciphertext,
    })
    .map_err(|_| "Cannot encode encrypted vault")?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("Credential vault is too large".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| "Cannot create encrypted vault file")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "Cannot protect vault file")?;
    }
    file.write_all(&bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| "Cannot write encrypted vault")?;
    if create {
        file.persist_noclobber(path)
    } else {
        file.persist(path)
    }
    .map_err(|_| "Cannot save encrypted vault")?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_processes_cannot_open_the_store_simultaneously() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.json");
        let lock = lock_store(&path).unwrap();
        assert!(lock_store(&path).is_err());
        drop(lock);
        assert!(lock_store(&path).is_ok());
    }
    #[test]
    fn failed_persistence_does_not_replace_in_memory_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.json");
        let mut store = FileVault::new(path.clone());
        store
            .create(
                "fixture vault password",
                BTreeMap::from([("key".into(), "original".into())]),
            )
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(store.write("key", "replacement").is_err());
        assert_eq!(store.read("key").unwrap().as_deref(), Some("original"));
    }
    #[test]
    fn restart_password_tampering_permissions_and_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.json");
        let mut vault = FileVault::new(path.clone());
        vault
            .create(
                "a long test password",
                BTreeMap::from([("key".into(), "secret-fixture".into())]),
            )
            .unwrap();
        let first = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&first).contains("secret-fixture"));
        vault.write("key", "secret-fixture").unwrap();
        assert_ne!(first, std::fs::read(&path).unwrap());
        assert!(vault.create("other password", BTreeMap::new()).is_err());
        vault.lock();
        assert!(vault.read("key").is_err());
        assert!(vault.unlock("wrong password").is_err());
        assert!(!vault.unlocked());
        vault.unlock("a long test password").unwrap();
        assert_eq!(
            vault.read("key").unwrap().as_deref(),
            Some("secret-fixture")
        );
        vault.write("key", "").unwrap();
        vault.lock();
        vault.unlock("a long test password").unwrap();
        assert_eq!(vault.read("key").unwrap(), None);
        vault.lock();
        let mut envelope: Envelope =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        envelope.ciphertext[0] ^= 1;
        std::fs::write(&path, serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert!(vault.unlock("a long test password").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
