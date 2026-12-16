//! Where API keys are kept.
//!
//! On Windows keys go into the Credential Manager, readable only by the current Windows user.
//! Other platforms (development and tests) use a file in the data directory.

use crate::{Paths, PlatformError, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Forces the file store on any platform when set to `file`. For tests that must not touch the
/// real Credential Manager.
pub const STORE_ENV: &str = "COLLABORATOR_CRED_STORE";

pub trait CredentialStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>>;
    fn set(&self, name: &str, secret: &str) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
}

/// The credential name for a reviewer seat's API key.
pub fn key_name(seat: u8) -> String {
    format!("supervisor-{seat}")
}

/// The store this build uses for real work.
pub fn default_store(paths: &Paths) -> Box<dyn CredentialStore> {
    let force_file = std::env::var(STORE_ENV).is_ok_and(|v| v == "file");
    #[cfg(windows)]
    {
        if !force_file && !paths.is_overridden() {
            return Box::new(crate::win::creds::WindowsStore::new("Collaborator"));
        }
        if !force_file {
            // A redirected data directory is a test or development run: keep its keys apart from
            // the real ones, still inside the Credential Manager.
            let tag = collab_core::util::fingerprint(&paths.data_dir().to_string_lossy());
            return Box::new(crate::win::creds::WindowsStore::new(&format!("Collaborator-dev-{tag}")));
        }
    }
    let _ = force_file;
    Box::new(FileStore::new(paths.data_dir().join("dev-credentials.json")))
}

/// Keys in a JSON file. Not protected beyond file permissions; development and tests only.
pub struct FileStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileStore {
    pub fn new(path: PathBuf) -> FileStore {
        FileStore { path, lock: Mutex::new(()) }
    }

    fn load(&self) -> Result<BTreeMap<String, String>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| PlatformError::Other(format!("凭据文件损坏：{e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn store(&self, map: &BTreeMap<String, String>) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(map).unwrap_or_default())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

impl CredentialStore for FileStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load()?.get(name).cloned())
    }

    fn set(&self, name: &str, secret: &str) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        map.insert(name.to_string(), secret.to_string());
        self.store(&map)
    }

    fn delete(&self, name: &str) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load()?;
        if map.remove(name).is_some() {
            self.store(&map)?;
        }
        Ok(())
    }
}

/// Keys in memory, for unit tests.
#[derive(Default)]
pub struct MemoryStore {
    map: Mutex<BTreeMap<String, String>>,
}

impl CredentialStore for MemoryStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        Ok(self.map.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned())
    }

    fn set(&self, name: &str, secret: &str) -> Result<()> {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        self.map.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exercise(store: &dyn CredentialStore) {
        assert_eq!(store.get("supervisor-1").unwrap(), None);
        store.set("supervisor-1", "first").unwrap();
        store.set("supervisor-2", "second").unwrap();
        store.set("supervisor-1", "replaced").unwrap();
        assert_eq!(store.get("supervisor-1").unwrap().as_deref(), Some("replaced"));
        store.delete("supervisor-1").unwrap();
        store.delete("supervisor-1").unwrap();
        assert_eq!(store.get("supervisor-1").unwrap(), None);
        assert_eq!(store.get("supervisor-2").unwrap().as_deref(), Some("second"));
    }

    #[test]
    fn memory_store_behaves() {
        exercise(&MemoryStore::default());
    }

    #[test]
    fn file_store_behaves_and_survives_reopening() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested").join("creds.json");
        exercise(&FileStore::new(path.clone()));
        assert_eq!(FileStore::new(path.clone()).get("supervisor-2").unwrap().as_deref(), Some("second"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn key_names_are_per_seat() {
        assert_eq!(key_name(1), "supervisor-1");
        assert_ne!(key_name(1), key_name(2));
    }
}
