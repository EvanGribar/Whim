// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[tauri::command]
fn ready(count: u32) {
    if let Ok(path) = std::env::var("WHIM_BENCH_FILE") {
        let _ = std::fs::write(path, count.to_string());
    }
}

fn main() {
    let script = include_str!("../../bench/ready.js").trim_end();
    // Skip the leading comment so the script is a single expression.
    let script = &script[script.find("new Promise").expect("ready.js")..];
    let report = format!(
        "window.addEventListener('DOMContentLoaded', () => {script}.then((count) => window.__TAURI_INTERNALS__.invoke('ready', {{ count }})));"
    );
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![ready])
        .setup(move |app| {
            tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default())
                .title("Whim")
                .inner_size(1600.0, 900.0)
                .initialization_script(&report)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run");
}
