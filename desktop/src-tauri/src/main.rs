// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod keys;
mod update;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use whim::chatgpt;
use whim::config::{self, Overrides, Settings, preset};
use whim::host::{self, Event, Host, Past, Reply, SessionEntry};
use whim::image::Image;
use whim::permissions::Mode;
use whim::provider::url_origin;

/// What the person chose during setup. The API key is not part of it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Setup {
    provider: String,
    /// Only for `custom`.
    base_url: Option<String>,
    model: String,
    folder: PathBuf,
}

struct Running {
    host: Host,
    /// The effort from the config file, used when the app has none chosen.
    effort: Option<String>,
}

#[derive(Default)]
struct App {
    /// The running agent. Replaced when another session is opened.
    running: Mutex<Option<Running>>,
}

impl App {
    fn running(&self) -> MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn setup_file(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("setup.json"))
}

fn saved_setup(app: &AppHandle) -> Option<Setup> {
    let data = std::fs::read(setup_file(app).ok()?).ok()?;
    serde_json::from_slice(&data).ok()
}

fn base_url(provider: &str, custom: Option<&str>) -> Result<String, String> {
    match preset(provider) {
        Some(p) => Ok(p.base_url.into()),
        None => custom
            .filter(|u| !u.trim().is_empty())
            .map(|u| u.trim().to_string())
            .ok_or_else(|| "enter the server's address".into()),
    }
}

/// The same settings the terminal client would resolve, with the choices made in
/// the app on top and the saved key offered as `WHIM_API_KEY`.
fn settings(setup: &Setup, mode: &str) -> Result<Settings, String> {
    let path = config::default_config_path();
    let file = match &path {
        Some(p) => config::load_file(p)?,
        None => None,
    };
    let url = base_url(&setup.provider, setup.base_url.as_deref())?;
    let plan = setup.provider == "chatgpt";
    // A ChatGPT plan has its own sign-in, and no API key is used with it.
    let key = url_origin(&url)
        .filter(|_| !plan)
        .and_then(|origin| keys::load(&origin));
    // "ask" keeps whatever the config file says, which defaults to asking.
    let (exec, write) = match mode {
        "allow" => (Some(Mode::Allow), Some(Mode::Allow)),
        "read" => (Some(Mode::Deny), Some(Mode::Deny)),
        _ => (None, None),
    };
    let overrides = Overrides {
        provider: Some(setup.provider.clone()),
        base_url: Some(url),
        model: Some(setup.model.clone()),
        exec,
        write,
        ..Default::default()
    };
    let env = |name: &str| match (name, &key) {
        ("WHIM_API_KEY", Some(k)) => Some(k.clone()),
        _ => std::env::var(name).ok(),
    };
    let s = config::resolve(file, path, &env, &overrides)?;
    s.validate_for_inference()?;
    if plan && plan_session()?.account().is_none() {
        return Err("continue with ChatGPT first".into());
    }
    Ok(s)
}

fn plan_path() -> Result<PathBuf, String> {
    let config = config::default_config_path().ok_or("cannot find your config directory")?;
    Ok(chatgpt::auth_path(&config))
}

/// The same sign-in the terminal client uses.
fn plan_session() -> Result<chatgpt::Session, String> {
    Ok(chatgpt::Session::new(Default::default(), plan_path()?))
}

#[derive(Serialize)]
struct Opened {
    session_id: String,
    /// What was shown before, when there is a record of it.
    events: Option<Vec<serde_json::Value>>,
    /// Otherwise, what the transcript still holds.
    history: Vec<Past>,
}

/// Start an agent for a new or saved session and make it the current one.
fn open(
    app: &AppHandle,
    setup: &Setup,
    mode: &str,
    resume: Option<&str>,
) -> Result<Opened, String> {
    let state: State<App> = app.state();
    let s = settings(setup, mode)?;
    let mut slot = state.running();
    if slot.as_ref().is_some_and(|r| r.host.is_busy()) {
        return Err("stop the running task first".into());
    }
    let (mut agent, instructions) = host::assemble(&setup.folder, &s, resume, true)?;
    let emitter = app.clone();
    let sink: host::Sink = Arc::new(move |event: Event| {
        let _ = emitter.emit("whim", event);
    });
    for (path, why) in &instructions.skipped {
        sink(Event::Notice {
            text: format!("Instruction file {path} not loaded: {why}"),
        });
    }
    for start in host::connect_mcp(&mut agent, &s) {
        if let Err(e) = start.result {
            sink(Event::Notice {
                text: format!("MCP server {} did not start: {e}", start.name),
            });
        }
    }
    let history = host::history(&agent);
    let host = Host::start(agent, sink);
    let session_id = host.session_id().to_string();
    let events = resume.and_then(|id| host::replay(&setup.folder, id));
    *slot = Some(Running {
        host,
        effort: s.effort.clone(),
    });
    Ok(Opened {
        session_id,
        events,
        history,
    })
}

#[tauri::command]
fn get_setup(app: AppHandle) -> Option<Setup> {
    saved_setup(&app).filter(|s| s.folder.is_dir())
}

/// Save the choices (and the key, if one was typed) and check they work.
#[tauri::command(async)]
fn connect(app: AppHandle, setup: Setup, key: Option<String>) -> Result<Opened, String> {
    if !setup.folder.is_dir() {
        return Err("choose a project folder".into());
    }
    if let Some(key) = key.filter(|k| !k.trim().is_empty()) {
        let url = base_url(&setup.provider, setup.base_url.as_deref())?;
        let origin = url_origin(&url).ok_or("the server address is not a URL")?;
        keys::save(&origin, key.trim())?;
    }
    let opened = open(&app, &setup, "ask", None)?;
    let file = setup_file(&app)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let data = serde_json::to_vec_pretty(&setup).map_err(|e| e.to_string())?;
    std::fs::write(file, data).map_err(|e| e.to_string())?;
    Ok(opened)
}

#[tauri::command(async)]
fn open_session(app: AppHandle, mode: String, id: Option<String>) -> Result<Opened, String> {
    let setup = saved_setup(&app).ok_or("finish setup first")?;
    open(&app, &setup, &mode, id.as_deref())
}

#[tauri::command(async)]
fn list_sessions(app: AppHandle) -> Vec<SessionEntry> {
    saved_setup(&app).map_or_else(Vec::new, |s| host::sessions(Path::new(&s.folder)))
}

/// An image pasted, dropped or picked in the window.
#[derive(Deserialize)]
struct Upload {
    name: String,
    data: Vec<u8>,
}

fn with_host<T>(app: &App, f: impl FnOnce(&Running) -> Result<T, String>) -> Result<T, String> {
    f(app.running().as_ref().ok_or("no session is open")?)
}

#[tauri::command(async)]
fn send(
    app: State<App>,
    task: String,
    images: Vec<Upload>,
    effort: Option<String>,
    check: Option<String>,
) -> Result<(), String> {
    let images = images
        .iter()
        .map(|u| Image::from_bytes(&u.name, &u.data))
        .collect::<Result<Vec<_>, _>>()?;
    with_host(&app, |r| {
        r.host.set_check(check.as_deref())?;
        r.host
            .set_effort(effort.as_deref().or(r.effort.as_deref()))?;
        r.host.run_with(&task, images)
    })
}

#[tauri::command]
fn compact(app: State<App>, focus: Option<String>, effort: Option<String>) -> Result<(), String> {
    with_host(&app, |r| {
        r.host
            .set_effort(effort.as_deref().or(r.effort.as_deref()))?;
        r.host.compact(focus.as_deref())
    })
}

/// The address of the signed-in ChatGPT account.
#[tauri::command(async)]
fn chatgpt_account() -> Option<String> {
    plan_session().ok()?.account().map(|a| a.email)
}

/// Sign in through the browser. The link is also sent to the window, in case
/// no browser opens.
#[tauri::command(async)]
fn chatgpt_login(app: AppHandle) -> Result<String, String> {
    let account = chatgpt::login(
        &Default::default(),
        &plan_path()?,
        &mut |url| {
            let _ = app.emit("chatgpt-link", url);
            chatgpt::open_browser(url);
        },
        Duration::from_secs(300),
    )?;
    Ok(account.email)
}

#[tauri::command(async)]
fn chatgpt_logout() -> Result<(), String> {
    chatgpt::logout(&Default::default(), &plan_path()?, true).map(|_| ())
}

#[tauri::command]
fn answer(app: State<App>, id: u64, choice: &str, reason: Option<String>) -> Result<(), String> {
    let reply = match choice {
        "once" => Reply::Once,
        "always" => Reply::Always,
        _ => Reply::Deny(reason),
    };
    with_host(&app, |r| r.host.answer(id, reply))
}

#[tauri::command]
fn cancel(app: State<App>) {
    if let Some(r) = app.running().as_ref() {
        r.host.cancel();
    }
}

#[tauri::command]
fn undo(app: State<App>) -> Result<(), String> {
    with_host(&app, |r| r.host.undo())
}

#[tauri::command(async)]
fn pick_folder(app: AppHandle) -> Option<PathBuf> {
    app.dialog()
        .file()
        .blocking_pick_folder()
        .and_then(|p| p.into_path().ok())
}

/// Model names the server offers. Used to fill the model list in setup.
#[tauri::command(async)]
fn list_models(provider: String, custom: Option<String>, key: Option<String>) -> Vec<String> {
    if provider == "chatgpt" {
        let models = plan_session().and_then(|s| s.models()).unwrap_or_default();
        return models.into_iter().map(|(slug, _)| slug).collect();
    }
    let Ok(url) = base_url(&provider, custom.as_deref()) else {
        return Vec::new();
    };
    let key = key
        .filter(|k| !k.trim().is_empty())
        .or_else(|| url_origin(&url).and_then(|origin| keys::load(&origin)));
    models_at(&url, key.as_deref()).unwrap_or_default()
}

fn models_at(url: &str, key: Option<&str>) -> Option<Vec<String>> {
    // The same rule as the agent: no key over plain HTTP to another machine.
    let key = key.filter(|_| whim::provider::key_allowed_for(url, false));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(4)))
        .max_redirects(0)
        .build()
        .into();
    let mut request = agent.get(format!("{}/models", url.trim_end_matches('/')));
    if let Some(key) = key {
        request = request.header("Authorization", format!("Bearer {}", key.trim()));
    }
    let text = request.call().ok()?.body_mut().read_to_string().ok()?;
    let body: serde_json::Value = serde_json::from_str(&text).ok()?;
    let mut names: Vec<String> = body["data"]
        .as_array()?
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect();
    names.sort();
    Some(names)
}

#[derive(Serialize)]
struct Local {
    provider: String,
    models: Vec<String>,
}

/// Local servers that are running now.
#[tauri::command(async)]
fn detect_local() -> Vec<Local> {
    ["ollama", "lmstudio", "llamacpp", "vllm"]
        .into_iter()
        .filter_map(|name| {
            let models = models_at(preset(name)?.base_url, None)?;
            Some(Local {
                provider: name.into(),
                models,
            })
        })
        .collect()
}

fn main() {
    // `list_models` may reach a hosted server before any agent has set this up.
    // The runtime uses ring, so the app does too.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(App::default())
        .manage(update::Ready::default())
        .invoke_handler(tauri::generate_handler![
            get_setup,
            connect,
            open_session,
            list_sessions,
            send,
            compact,
            chatgpt_account,
            chatgpt_login,
            chatgpt_logout,
            answer,
            cancel,
            undo,
            pick_folder,
            list_models,
            detect_local,
            update::check_update,
            update::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Whim");
}
