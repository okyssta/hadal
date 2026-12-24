//! Credential store for the TUI. Secrets live only in `<HADAL_HOME>/auth.json`
//! and never in config.toml, SQLite UI state, logs or screen captures.
//!
//! The file keeps the legacy `provider -> {"type":"api","key":"…"}` shape and
//! additionally supports multiple named accounts:
//!
//! ```json
//! { "openai": { "active": "a-1", "key": "…",
//!     "accounts": [{"id":"a-1","label":"Work","key":"…","created_at":"…"}] } }
//! ```
//!
//! The top-level `key` mirrors the active account for older Hadal builds.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub key: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderCredential {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    /// Mirror of the active key for legacy readers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "type")]
    pub kind: Option<String>,
}

impl ProviderCredential {
    pub fn active_account(&self) -> Option<&Account> {
        let active = self.active.as_deref();
        self.accounts
            .iter()
            .find(|a| active == Some(a.id.as_str()))
            .or_else(|| self.accounts.first())
    }
    pub fn active_key(&self) -> Option<&str> {
        self.active_account()
            .map(|a| a.key.as_str())
            .or(self.key.as_deref())
            .filter(|k| !k.trim().is_empty())
    }
    /// Normalize a legacy entry into one account.
    fn migrate(&mut self, provider: &str) {
        if self.accounts.is_empty() {
            if let Some(key) = self.key.clone().filter(|k| !k.trim().is_empty()) {
                let id = format!("legacy-{}", short_hash(provider));
                self.accounts.push(Account {
                    id: id.clone(),
                    label: "Default".into(),
                    key,
                    created_at: String::new(),
                });
                self.active = Some(id);
            }
        }
        if self.active.is_none() {
            self.active = self.accounts.first().map(|a| a.id.clone());
        }
        if self.key.is_none() {
            self.key = self.active_key().map(str::to_string);
        }
    }
}

pub type Store = BTreeMap<String, ProviderCredential>;

pub fn store_path() -> std::path::PathBuf {
    hadal_core::config::hadal_home().join("auth.json")
}

/// Read and normalize the store. Malformed JSON yields an empty store; callers
/// must treat that as "no credentials", never overwrite silently.
pub fn load() -> Store {
    let text = std::fs::read_to_string(store_path()).unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let mut out = Store::new();
    if let Some(obj) = value.as_object() {
        for (provider, entry) in obj {
            // Legacy bare string: "provider": "sk-…"
            let mut cred = if let Some(s) = entry.as_str() {
                ProviderCredential {
                    key: Some(s.to_string()),
                    ..Default::default()
                }
            } else {
                serde_json::from_value::<ProviderCredential>(entry.clone()).unwrap_or_default()
            };
            cred.migrate(provider);
            out.insert(provider.clone(), cred);
        }
    }
    out
}

pub fn save(store: &Store) -> std::result::Result<(), String> {
    let path = store_path();
    let text = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    hadal_core::config::write_atomic(&path, text.as_bytes()).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn accounts(provider: &str) -> Vec<Account> {
    load()
        .remove(provider)
        .map(|c| c.accounts)
        .unwrap_or_default()
}

pub fn account_count(provider: &str) -> usize {
    accounts(provider).len()
}

pub fn active_account(provider: &str) -> Option<Account> {
    load()
        .remove(provider)
        .and_then(|c| c.active_account().cloned())
}

pub fn active_key(provider: &str) -> Option<String> {
    load()
        .remove(provider)
        .and_then(|c| c.active_key().map(str::to_string))
}

/// Add one account and make it active. The key is never logged.
pub fn add_account(provider: &str, label: &str, key: &str) -> std::result::Result<String, String> {
    let key = key.trim();
    if key.is_empty() || key.contains('\n') || key.contains('\r') {
        return Err("empty or multiline key".into());
    }
    let mut store = load();
    let cred = store.entry(provider.to_string()).or_default();
    let id = next_id(cred);
    cred.accounts.push(Account {
        id: id.clone(),
        label: label.trim().to_string(),
        key: key.to_string(),
        created_at: now(),
    });
    cred.active = Some(id.clone());
    cred.key = Some(key.to_string());
    save(&store)?;
    Ok(id)
}

pub fn set_active(provider: &str, id: &str) -> std::result::Result<(), String> {
    let mut store = load();
    let Some(cred) = store.get_mut(provider) else {
        return Err("no saved account".into());
    };
    if !cred.accounts.iter().any(|a| a.id == id) {
        return Err("unknown account".into());
    }
    cred.active = Some(id.to_string());
    cred.key = cred.active_key().map(str::to_string);
    save(&store)
}

pub fn rename_account(provider: &str, id: &str, label: &str) -> std::result::Result<(), String> {
    let mut store = load();
    let Some(cred) = store.get_mut(provider) else {
        return Err("no saved account".into());
    };
    let Some(account) = cred.accounts.iter_mut().find(|a| a.id == id) else {
        return Err("unknown account".into());
    };
    account.label = label.trim().to_string();
    save(&store)
}

pub fn remove_account(provider: &str, id: &str) -> std::result::Result<(), String> {
    let mut store = load();
    let Some(cred) = store.get_mut(provider) else {
        return Err("no saved account".into());
    };
    let was_active = cred.active.as_deref() == Some(id);
    cred.accounts.retain(|a| a.id != id);
    if was_active {
        cred.active = cred.accounts.first().map(|a| a.id.clone());
        cred.key = cred.active_key().map(str::to_string);
    }
    if cred.accounts.is_empty() {
        store.remove(provider);
    }
    save(&store)
}

fn next_id(cred: &ProviderCredential) -> String {
    let mut n = cred.accounts.len() + 1;
    loop {
        let id = format!("a-{}", n);
        if !cred.accounts.iter().any(|a| a.id == id) {
            return id;
        }
        n += 1;
    }
}

fn short_hash(s: &str) -> u64 {
    let mut h: u64 = 1469598103934665603;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn with_temp_home<T>(f: impl FnOnce() -> T) -> T {
        let _guard = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "hadal-creds-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let old = std::env::var_os("HADAL_HOME");
        // Safety: the test name is unique and tests run sequentially here.
        unsafe { std::env::set_var("HADAL_HOME", &dir) };
        let out = f();
        match old {
            Some(v) => unsafe { std::env::set_var("HADAL_HOME", v) },
            None => unsafe { std::env::remove_var("HADAL_HOME") },
        }
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    #[test]
    fn legacy_string_migrates_to_one_account() {
        with_temp_home(|| {
            std::fs::write(store_path(), r#"{"openai":"sk-legacy"}"#).unwrap();
            let accounts = accounts("openai");
            assert_eq!(accounts.len(), 1);
            assert_eq!(accounts[0].key, "sk-legacy");
            assert_eq!(active_key("openai").as_deref(), Some("sk-legacy"));
        });
    }

    #[test]
    fn add_activate_rename_remove() {
        with_temp_home(|| {
            let a = add_account("desk", "Work", "k1").unwrap();
            let b = add_account("desk", "Home", "k2").unwrap();
            assert_eq!(account_count("desk"), 2);
            assert_eq!(active_key("desk").as_deref(), Some("k2"));
            set_active("desk", &a).unwrap();
            assert_eq!(active_key("desk").as_deref(), Some("k1"));
            rename_account("desk", &b, "Laptop").unwrap();
            assert!(accounts("desk").iter().any(|x| x.label == "Laptop"));
            remove_account("desk", &a).unwrap();
            assert_eq!(active_key("desk").as_deref(), Some("k2"));
            remove_account("desk", &b).unwrap();
            assert_eq!(account_count("desk"), 0);
        });
    }
}
