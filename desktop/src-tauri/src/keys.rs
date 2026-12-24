//! API keys, one per server origin, so a key saved for one server is never sent
//! to another. Windows Credential Manager on Windows; elsewhere kept only until
//! the app closes.

#[cfg(windows)]
fn entry(origin: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new("Whim", origin).map_err(|e| e.to_string())
}

#[cfg(windows)]
pub fn save(origin: &str, key: &str) -> Result<(), String> {
    entry(origin)?.set_password(key).map_err(|e| e.to_string())
}

#[cfg(windows)]
pub fn load(origin: &str) -> Option<String> {
    entry(origin).ok()?.get_password().ok()
}

#[cfg(not(windows))]
mod memory {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    pub static KEYS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);
}

#[cfg(not(windows))]
pub fn save(origin: &str, key: &str) -> Result<(), String> {
    let mut keys = memory::KEYS.lock().unwrap_or_else(|e| e.into_inner());
    keys.insert(origin.into(), key.into());
    Ok(())
}

#[cfg(not(windows))]
pub fn load(origin: &str) -> Option<String> {
    let keys = memory::KEYS.lock().unwrap_or_else(|e| e.into_inner());
    keys.get(origin).cloned()
}
