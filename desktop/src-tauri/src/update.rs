//! Updates for the installed app. A newer release is downloaded in the
//! background, its signature checked, and it is installed when the person says
//! so. Store installs are updated by the Store, and a bare executable that was
//! never installed is left alone.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri::{AppHandle, Manager, State, Url};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::App;

/// Where the newest release describes itself. Changed only by test builds.
const URL: &str = match option_env!("WHIM_UPDATE_URL") {
    Some(url) => url,
    None => "https://github.com/EvanGribar/Whim/releases/latest/download/latest.json",
};

/// The public half of the release signing key, set when releases are built.
/// A build without it never updates itself.
const PUBKEY: Option<&str> = option_env!("WHIM_UPDATE_PUBKEY");

/// An update that has been downloaded and verified.
#[derive(Default)]
pub struct Ready(Mutex<Option<(Update, Vec<u8>)>>);

impl Ready {
    fn get(&self) -> MutexGuard<'_, Option<(Update, Vec<u8>)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The key to verify with, if this copy of the app is the one to update itself.
fn pubkey() -> Option<&'static str> {
    let installed = bundle_type() == Some(BundleType::Nsis);
    PUBKEY
        .map(str::trim)
        .filter(|key| !key.is_empty() && installed && !packaged())
}

/// Whether Windows runs this as a package, which is how the Store installs it.
#[cfg(windows)]
fn packaged() -> bool {
    use windows_sys::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    let mut length = 0;
    // SAFETY: with a length of zero nothing is written through the null pointer.
    let result = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
    result != APPMODEL_ERROR_NO_PACKAGE
}

#[cfg(not(windows))]
fn packaged() -> bool {
    false
}

/// Look for a newer release and download it. Returns its version.
#[tauri::command]
pub async fn check_update(
    app: AppHandle,
    ready: State<'_, Ready>,
) -> Result<Option<String>, String> {
    let Some(pubkey) = pubkey() else {
        return Ok(None);
    };
    let url = Url::parse(URL).map_err(|e| e.to_string())?;
    let closing = app.clone();
    let updater = app
        .updater_builder()
        .endpoints(vec![url])
        .map_err(|e| e.to_string())?
        .pubkey(pubkey)
        .timeout(Duration::from_secs(30))
        // The installer ends this process, so stop the agent and what it started.
        .on_before_exit(move || *closing.state::<App>().running() = None)
        .build()
        .map_err(|e| e.to_string())?;
    let Some(mut update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let version = update.version.clone();
    if ready
        .get()
        .as_ref()
        .is_none_or(|(u, _)| u.version != version)
    {
        update.timeout = Some(Duration::from_secs(600));
        // Fails unless the download is signed with the release key.
        let bytes = update
            .download(|_, _| {}, || {})
            .await
            .map_err(|e| e.to_string())?;
        *ready.get() = Some((update, bytes));
    }
    Ok(Some(version))
}

/// Run the downloaded installer. On success the app exits and reopens updated.
#[tauri::command(async)]
pub fn install_update(app: State<App>, ready: State<Ready>) -> Result<(), String> {
    if app.running().as_ref().is_some_and(|r| r.host.is_busy()) {
        return Err("a task is still running".into());
    }
    let ready = ready.get();
    let (update, bytes) = ready.as_ref().ok_or("no update is downloaded")?;
    update.install(bytes).map_err(|e| e.to_string())
}
