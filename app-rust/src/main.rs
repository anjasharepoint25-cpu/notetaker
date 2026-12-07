// No console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use notetaker::{recorder, server, store};
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::webview::DownloadEvent;
use tauri::{WebviewUrl, WebviewWindowBuilder};

const INIT: &str = r#"
window.__NOTETAKER_APP__ = { platform: "PLATFORM" };
"#;

/// ~/Downloads/<name>, adding " (2)" etc. if the name is taken.
fn free_download_path(name: &str) -> PathBuf {
    let dir = dirs::download_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Downloads"));
    let p = std::path::Path::new(name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("download").to_string();
    let ext = p.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let mut path = dir.join(name);
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    path
}

fn main() {
    store::log(&format!("Notetaker {} started", env!("CARGO_PKG_VERSION")));
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        store::log(&format!("crash: {info}"));
        default_hook(info);
    }));
    if let Err(e) = server::spawn() {
        // most likely Notetaker is already open; the window still works with it
        store::log(&format!("server: {e}"));
    }
    let platform = if cfg!(target_os = "macos") { "mac" } else if cfg!(windows) { "win" } else { "linux" };
    let last_download: &'static Mutex<Option<PathBuf>> = Box::leak(Box::new(Mutex::new(None)));

    let app = tauri::Builder::default()
        .setup(move |app| {
            let url = format!("http://{}/", server::ADDR).parse().expect("valid url");
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                .title("Notetaker")
                .inner_size(1200.0, 800.0)
                .min_inner_size(760.0, 520.0)
                .disable_drag_drop_handler()
                .initialization_script(INIT.replace("PLATFORM", platform))
                .on_download(move |_webview, event| {
                    match event {
                        DownloadEvent::Requested { destination, .. } => {
                            let name = destination
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("download")
                                .to_string();
                            let path = free_download_path(&name);
                            *destination = path.clone();
                            *last_download.lock().unwrap() = Some(path);
                        }
                        DownloadEvent::Finished { path, success, .. } => {
                            let path = path.or_else(|| last_download.lock().unwrap().take());
                            if let (true, Some(path)) = (success, path) {
                                #[cfg(target_os = "macos")]
                                let _ = std::process::Command::new("open").arg("-R").arg(&path).spawn();
                                #[cfg(windows)]
                                let _ = std::process::Command::new("explorer")
                                    .arg(format!("/select,{}", path.display()))
                                    .spawn();
                                let _ = path;
                            }
                        }
                        _ => {}
                    }
                    true
                });
            #[cfg(target_os = "macos")]
            {
                use tauri::window::{Effect, EffectsBuilder};
                builder = builder
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true)
                    .transparent(true)
                    .effects(EffectsBuilder::new().effect(Effect::Sidebar).build());
            }
            builder.build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while starting Notetaker");

    app.run(|_app, event| {
        if let tauri::RunEvent::Exit = event {
            recorder::shutdown();
        }
    });
}
