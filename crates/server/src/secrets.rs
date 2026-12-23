//! Where credentials for outside services are kept. In the app this is the
//! operating system's secret store (Windows Credential Manager, macOS
//! Keychain, the Secret Service on Linux), so a key is never in the database,
//! in a file, or in a backup of the books.

use std::collections::HashMap;
use std::sync::Mutex;

/// Secrets by name. Errors are plain text for the owner and never contain a secret.
pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>, String>;
    fn set(&self, name: &str, secret: &str) -> Result<(), String>;
    /// Removing a secret that is not there is not an error.
    fn delete(&self, name: &str) -> Result<(), String>;
}

/// The most characters kept in one place of the operating system's store. Windows allows 2,560 bytes, two to a
/// character, and a key file is longer than that; a longer secret is kept in several places.
const PART: usize = 1200;
const IN_PARTS: &str = "skutrix-books-secret-in-parts:";

fn part(name: &str, number: usize) -> String {
    format!("{name}.part{number}")
}

/// Splits long secrets over several places of a store that limits their size.
struct InParts<S>(S);

impl<S: SecretStore> InParts<S> {
    fn count(&self, name: &str) -> Result<usize, String> {
        Ok(self.0.get(name)?.and_then(|s| s.strip_prefix(IN_PARTS).and_then(|n| n.parse().ok())).unwrap_or(0))
    }
}

impl<S: SecretStore> SecretStore for InParts<S> {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        let parts = self.count(name)?;
        if parts == 0 {
            return self.0.get(name);
        }
        let mut whole = String::new();
        for number in 1..=parts {
            match self.0.get(&part(name, number))? {
                Some(text) => whole.push_str(&text),
                None => return Ok(None),
            }
        }
        Ok(Some(whole))
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        let before = self.count(name)?;
        let characters: Vec<char> = secret.chars().collect();
        let parts: Vec<String> = if characters.len() > PART { characters.chunks(PART).map(|c| c.iter().collect()).collect() } else { Vec::new() };
        for (index, text) in parts.iter().enumerate() {
            self.0.set(&part(name, index + 1), text)?;
        }
        self.0.set(name, &if parts.is_empty() { secret.to_string() } else { format!("{IN_PARTS}{}", parts.len()) })?;
        (parts.len() + 1..=before).try_for_each(|number| self.0.delete(&part(name, number)))
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        (1..=self.count(name)?).try_for_each(|number| self.0.delete(&part(name, number)))?;
        self.0.delete(name)
    }
}

/// The operating system's secret store, under one service name.
pub struct OsSecrets(InParts<OneOsSecret>);

impl OsSecrets {
    pub fn new(service: impl Into<String>) -> Self {
        OsSecrets(InParts(OneOsSecret { service: service.into() }))
    }
}

impl SecretStore for OsSecrets {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        self.0.get(name)
    }
    fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        self.0.set(name, secret)
    }
    fn delete(&self, name: &str) -> Result<(), String> {
        self.0.delete(name)
    }
}

struct OneOsSecret {
    service: String,
}

impl OneOsSecret {
    fn entry(&self, name: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(&self.service, name).map_err(|e| format!("the system's secret store is not available: {e}"))
    }
}

impl SecretStore for OneOsSecret {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        match self.entry(name)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("could not read from the system's secret store: {e}")),
        }
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        self.entry(name)?.set_password(secret).map_err(|e| format!("could not save to the system's secret store: {e}"))
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("could not remove from the system's secret store: {e}")),
        }
    }
}

/// Secrets held in memory, for tests.
#[derive(Default)]
pub struct MemorySecrets(Mutex<HashMap<String, String>>);

impl MemorySecrets {
    pub fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn names(&self) -> Vec<String> {
        self.0.lock().unwrap().keys().cloned().collect()
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }

    fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(name.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes to the real secret store of whoever runs it, so it only runs when asked for:
    /// `cargo test -p skutrix-books-server os_secret_store -- --ignored`
    #[test]
    #[ignore]
    fn os_secret_store_keeps_and_forgets_a_secret() {
        let store = OsSecrets::new("skutrix-books-selftest");
        let name = "selftest-entry";
        store.delete(name).unwrap();
        assert_eq!(store.get(name).unwrap(), None);
        store.set(name, "not-a-real-secret-1").unwrap();
        store.set(name, "not-a-real-secret-2").unwrap();
        assert_eq!(store.get(name).unwrap().as_deref(), Some("not-a-real-secret-2"));
        // A second handle, as after a restart, reads the same entry.
        assert_eq!(OsSecrets::new("skutrix-books-selftest").get(name).unwrap().as_deref(), Some("not-a-real-secret-2"));
        let long = "x".repeat(4000);
        store.set(name, &long).unwrap();
        assert_eq!(store.get(name).unwrap(), Some(long));
        store.delete(name).unwrap();
        store.delete(name).unwrap();
        assert_eq!(store.get(name).unwrap(), None);
    }

    /// A store like Windows' own, which refuses anything over 2,560 bytes at two bytes a character.
    #[derive(Default)]
    struct Small(MemorySecrets);

    impl SecretStore for Small {
        fn get(&self, name: &str) -> Result<Option<String>, String> {
            self.0.get(name)
        }
        fn set(&self, name: &str, secret: &str) -> Result<(), String> {
            if secret.encode_utf16().count() * 2 > 2560 { Err("too long".into()) } else { self.0.set(name, secret) }
        }
        fn delete(&self, name: &str) -> Result<(), String> {
            self.0.delete(name)
        }
    }

    #[test]
    fn a_secret_longer_than_the_store_allows_is_kept_whole_and_leaves_nothing_behind() {
        let store = InParts(Small::default());
        let long: String = ('a'..='z').cycle().take(3000).collect();
        store.set("key", &long).unwrap();
        assert_eq!(store.get("key").unwrap().as_deref(), Some(long.as_str()));
        assert_eq!(store.0 .0.len(), 4);
        store.set("key", "short").unwrap();
        assert_eq!((store.get("key").unwrap().as_deref(), store.0 .0.len()), (Some("short"), 1));
        store.set("key", &long).unwrap();
        store.delete("key").unwrap();
        assert!(store.0 .0.is_empty());
    }

    #[test]
    fn memory_secrets_behave_the_same() {
        let store = MemorySecrets::default();
        assert_eq!(store.get("a").unwrap(), None);
        store.set("a", "x").unwrap();
        assert_eq!((store.get("a").unwrap().as_deref(), store.len()), (Some("x"), 1));
        store.delete("a").unwrap();
        store.delete("a").unwrap();
        assert!(store.is_empty());
    }
}
