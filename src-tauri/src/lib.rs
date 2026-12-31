mod db;
mod media;
mod runner;
#[cfg(test)]
mod test_files;
mod video;

use crate::db::{
    AppSettings, Database, FindingsPage, FindingsQuery, FolderProgress, RunLogEntry, RunRecord,
    WindowPlace,
};
use crate::media::{
    AuditTier, ToolAvailability, detect_magic, hex_prefix, hex_suffix, media_kind, read_slice,
    run_tool_output, usual_ext,
};
use crate::runner::{ActiveSnapshot, ArchiveInventory, AuditEvent, AuditRunner};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::window::{Effect, EffectsBuilder, ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Emitter, Manager, State, Theme};

struct AppState {
    runner: Arc<AuditRunner>,
    mica_enabled: AtomicBool,
}

#[derive(Serialize)]
struct StatusResponse {
    settings: AppSettings,
    tools: ToolAvailability,
    snapshot: ActiveSnapshot,
    inventory: Option<ArchiveInventory>,
    recent_runs: Vec<RunRecord>,
    db_path: String,
    read_only: bool,
    mica: bool,
}

#[derive(Serialize)]
struct RunDetailResponse {
    run: RunRecord,
    folders: Vec<FolderProgress>,
    logs: Vec<RunLogEntry>,
}

#[derive(Deserialize)]
struct StartRunArgs {
    tier: Option<String>,
    folders: Option<Vec<String>>,
    resume_run_id: Option<String>,
    concurrency: Option<usize>,
    target_root: Option<String>,
}

#[derive(Serialize)]
struct InspectResponse {
    rel_path: String,
    abs_path: String,
    size_bytes: u64,
    ext: String,
    media_kind: String,
    detected_magic: String,
    head_hex: String,
    tail_hex: String,
    probe_summary: Option<serde_json::Value>,
    can_preview_image: bool,
    can_preview_video_frame: bool,
}

#[tauri::command]
fn get_status(state: State<'_, AppState>) -> StatusResponse {
    let settings = state.runner.db.get_settings().unwrap_or_default();
    let snapshot = state.runner.get_snapshot();
    let inventory = state.runner.cached_inventory.lock().unwrap().clone();
    let recent_runs = state.runner.db.list_runs(15).unwrap_or_default();

    StatusResponse {
        settings,
        tools: state.runner.tools.clone(),
        snapshot,
        inventory,
        recent_runs,
        db_path: state.runner.db.path.to_string_lossy().to_string(),
        read_only: true,
        mica: state.mica_enabled.load(Ordering::Relaxed),
    }
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut settings: AppSettings,
) -> Result<AppSettings, String> {
    settings.concurrency = settings.concurrency.clamp(1, 8);
    if settings.tiny_photo_bytes == 0 {
        settings.tiny_photo_bytes = 1024;
    }
    if settings.tiny_video_bytes == 0 {
        settings.tiny_video_bytes = 10_240;
    }
    state
        .runner
        .db
        .save_settings(&settings)
        .map_err(|e| e.to_string())?;
    apply_window_theme(&app, &settings.theme);
    Ok(settings)
}

#[tauri::command]
async fn scan_inventory(
    state: State<'_, AppState>,
    target_root: Option<String>,
) -> Result<ArchiveInventory, String> {
    let settings = state.runner.db.get_settings().unwrap_or_default();
    let target = target_root
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(settings.target_root);
    let runner = Arc::clone(&state.runner);
    tauri::async_runtime::spawn_blocking(move || runner.scan_inventory(&target))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn start_run(state: State<'_, AppState>, args: StartRunArgs) -> Result<RunRecord, String> {
    let mut settings = state.runner.db.get_settings().unwrap_or_default();
    if let Some(c) = args.concurrency {
        settings.concurrency = c.clamp(1, 8);
    }
    if let Some(root) = args.target_root.filter(|s| !s.trim().is_empty()) {
        settings.target_root = root;
    }
    let tier = AuditTier::parse(args.tier.as_deref().unwrap_or("tier1"));
    // No list means every folder. An empty one means that none was chosen.
    if args.folders.as_ref().is_some_and(Vec::is_empty) {
        return Err("Choose at least one folder to audit".to_string());
    }
    let folders = args.folders.unwrap_or_default();
    state
        .runner
        .db
        .save_settings(&settings)
        .map_err(|e| e.to_string())?;

    state
        .runner
        .start_audit(settings, tier, folders, args.resume_run_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn stop_run(state: State<'_, AppState>) -> bool {
    state.runner.stop()
}

#[tauri::command]
fn list_runs(state: State<'_, AppState>) -> Result<Vec<RunRecord>, String> {
    state.runner.db.list_runs(25).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_run_detail(state: State<'_, AppState>, run_id: String) -> Result<RunDetailResponse, String> {
    let run = state
        .runner
        .db
        .get_run(&run_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Run not found".to_string())?;
    let folders = state
        .runner
        .db
        .get_folder_progress(&run_id)
        .unwrap_or_default();
    let logs = state
        .runner
        .db
        .get_run_logs(&run_id, 400)
        .unwrap_or_default();
    Ok(RunDetailResponse { run, folders, logs })
}

#[tauri::command]
fn get_findings(
    state: State<'_, AppState>,
    run_id: String,
    query: FindingsQuery,
) -> Result<FindingsPage, String> {
    state
        .runner
        .db
        .query_findings(&run_id, &query)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn export_csv_to_path(
    state: State<'_, AppState>,
    run_id: String,
    only_issues: bool,
    dest_path: String,
) -> Result<String, String> {
    let settings = state.runner.db.get_settings().unwrap_or_default();
    let dest = PathBuf::from(&dest_path);

    // Safety guard: refuse writing CSV reports inside a read-only backup folder, either
    // the one chosen now or the one the run read.
    let dest_parent = std::fs::canonicalize(dest.parent().unwrap_or(&dest));
    for root in [settings.target_root, run_root(&state.runner.db, &run_id)?] {
        if let (Ok(root), Ok(parent)) = (std::fs::canonicalize(root), &dest_parent)
            && parent.starts_with(&root)
        {
            return Err(
                "Refusing to write CSV inside the read-only backup folder. Pick a folder on another drive."
                    .to_string(),
            );
        }
    }

    let csv = state
        .runner
        .db
        .export_findings_csv(&run_id, only_issues)
        .map_err(|e| e.to_string())?;
    std::fs::write(&dest, csv).map_err(|e| format!("Failed to write CSV: {e}"))?;
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command]
async fn inspect_file(
    state: State<'_, AppState>,
    run_id: String,
    rel_path: String,
) -> Result<InspectResponse, String> {
    let canon = resolve_run_path(&state.runner.db, &run_id, &rel_path)?;
    let tools = state.runner.tools.clone();

    tauri::async_runtime::spawn_blocking(move || -> Result<InspectResponse, String> {
        let meta = std::fs::metadata(&canon).map_err(|e| e.to_string())?;
        let size_bytes = meta.len();
        let ext = canon
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        let media_kind = media_kind(&canon, &ext, size_bytes).to_string();

        let (head, tail) = if size_bytes > 0 {
            let mut f = File::open(&canon).map_err(|e| e.to_string())?;
            let h = read_slice(&mut f, 0, 4096.min(size_bytes as usize)).unwrap_or_default();
            let t_len = 64.min(size_bytes as usize);
            let t = read_slice(&mut f, size_bytes - t_len as u64, t_len).unwrap_or_default();
            (h, t)
        } else {
            (Vec::new(), Vec::new())
        };

        let probe_summary = if media_kind == "video" && tools.ffprobe && size_bytes > 0 {
            let p = canon.to_string_lossy();
            run_tool_output(
                "ffprobe",
                &[
                    "-v",
                    "error",
                    "-print_format",
                    "json",
                    "-show_format",
                    "-show_streams",
                    &p,
                ],
            )
            .ok()
            .and_then(|o| {
                if o.status.success() {
                    serde_json::from_slice::<serde_json::Value>(&o.stdout).ok()
                } else {
                    Some(json!({
                        "ffprobe_error": String::from_utf8_lossy(&o.stderr).trim().to_string()
                    }))
                }
            })
        } else {
            None
        };

        Ok(InspectResponse {
            rel_path,
            abs_path: strip_verbatim_prefix(&canon),
            size_bytes,
            ext,
            media_kind: media_kind.clone(),
            detected_magic: detect_magic(&head).to_string(),
            head_hex: hex_prefix(&head, 32),
            tail_hex: hex_suffix(&tail, 32),
            probe_summary,
            can_preview_image: media_kind == "photo" && size_bytes > 0,
            can_preview_video_frame: media_kind == "video" && tools.ffmpeg && size_bytes > 0,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn reveal_in_explorer(
    state: State<'_, AppState>,
    run_id: String,
    rel_path: String,
) -> Result<(), String> {
    let canon = resolve_run_path(&state.runner.db, &run_id, &rel_path)?;
    let clean = strip_verbatim_prefix(&canon);
    std::process::Command::new("explorer.exe")
        .arg(format!("/select,{clean}"))
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The folder a run read, which may not be the one chosen now.
fn run_root(db: &Database, run_id: &str) -> Result<String, String> {
    db.get_run(run_id)
        .map_err(|e| e.to_string())?
        .map(|run| run.target_root)
        .ok_or_else(|| "Run not found".to_string())
}

fn resolve_run_path(db: &Database, run_id: &str, rel_path: &str) -> Result<PathBuf, String> {
    resolve_confined_path(&run_root(db, run_id)?, rel_path)
}

/// Strictly confines `rel_path` inside `target_root` (read-only access only).
fn resolve_confined_path(root_str: &str, rel_path: &str) -> Result<PathBuf, String> {
    let root = std::fs::canonicalize(root_str).map_err(|e| format!("Invalid target root: {e}"))?;
    let candidate = root.join(rel_path);
    let canon = std::fs::canonicalize(&candidate).map_err(|e| format!("File not found: {e}"))?;
    if !canon.starts_with(&root) {
        return Err("Path outside archive root".to_string());
    }
    Ok(canon)
}

fn strip_verbatim_prefix(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

fn resolve_db_path() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(local_app_data)
            .join("trust-issues")
            .join("audit.db");
    }
    PathBuf::from("data").join("audit.db")
}

/// Closes the window without asking, once the page has.
#[tauri::command]
fn close_window(window: tauri::Window) -> Result<(), String> {
    save_window_place(&window);
    window.destroy().map_err(|e| e.to_string())
}

fn save_window_place(window: &tauri::Window) {
    if window.is_minimized().unwrap_or(true) {
        return;
    }
    let db = &window.state::<AppState>().runner.db;
    let maximized = window.is_maximized().unwrap_or(false);
    let place = if maximized {
        // The size to go back to from maximized is the one from before.
        db.get_window_place()
            .map(|place| WindowPlace { maximized, ..place })
    } else {
        None
    };
    let place = place.or_else(|| {
        let (at, size) = (window.outer_position().ok()?, window.inner_size().ok()?);
        Some(WindowPlace {
            x: at.x,
            y: at.y,
            width: size.width,
            height: size.height,
            maximized,
        })
    });
    if let Some(place) = place {
        let _ = db.save_window_place(&place);
    }
}

fn restore_window_place(window: &tauri::WebviewWindow, place: WindowPlace) {
    let screens: Vec<_> = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            (
                m.position().x,
                m.position().y,
                m.size().width,
                m.size().height,
            )
        })
        .collect();
    if place.is_reachable(&screens) {
        // The position first, since a screen with another scale changes the size.
        let _ = window.set_position(tauri::PhysicalPosition::new(place.x, place.y));
        let _ = window.set_size(tauri::PhysicalSize::new(place.width, place.height));
    }
    if place.maximized {
        let _ = window.maximize();
    }
}

fn apply_window_theme(app: &AppHandle, theme_pref: &str) {
    if let Some(win) = app.get_webview_window("main") {
        let t = match theme_pref {
            "dark" => Some(Theme::Dark),
            "light" => Some(Theme::Light),
            _ => None,
        };
        let _ = win.set_theme(t);
    }
}

fn handle_preview_protocol(
    app: &AppHandle,
    req: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let query = req.uri().query().unwrap_or("");
    let param = |name: &str| {
        query
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .find(|(key, _)| *key == name)
            .and_then(|(_, v)| urlencoding::decode(v).ok())
            .map(|c| c.into_owned())
            .unwrap_or_default()
    };

    let state = app.state::<AppState>();
    let canon = match resolve_run_path(&state.runner.db, &param("run"), &param("path")) {
        Ok(p) => p,
        Err(msg) => {
            return tauri::http::Response::builder()
                .status(404)
                .header("Access-Control-Allow-Origin", "*")
                .body(msg.into_bytes())
                .unwrap();
        }
    };

    let ext = canon
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let size_bytes = canon.metadata().map_or(0, |meta| meta.len());
    let media_kind = media_kind(&canon, &ext, size_bytes);
    let tools = &state.runner.tools;

    if media_kind == "photo"
        && matches!(
            usual_ext(&ext),
            ".jpg" | ".png" | ".gif" | ".webp" | ".bmp" | ".avif"
        )
    {
        if let Ok(bytes) = std::fs::read(&canon) {
            let mime = mime_guess::from_ext(&usual_ext(&ext)[1..]).first_or_octet_stream();
            return tauri::http::Response::builder()
                .status(200)
                .header("Content-Type", mime.as_ref())
                .header("Access-Control-Allow-Origin", "*")
                .body(bytes)
                .unwrap();
        }
    }

    if media_kind == "photo" && tools.magick {
        // The first picture of a file that has several, such as the layers of a PSD.
        let p = format!("{}[0]", canon.to_string_lossy());
        if let Ok(out) = run_tool_output(
            "magick",
            &[&p, "-auto-orient", "-resize", "1600x1600>", "jpeg:-"],
        ) {
            if out.status.success() && !out.stdout.is_empty() {
                return tauri::http::Response::builder()
                    .status(200)
                    .header("Content-Type", "image/jpeg")
                    .header("Access-Control-Allow-Origin", "*")
                    .body(out.stdout)
                    .unwrap();
            }
        }
    }

    if media_kind == "video" && tools.ffmpeg {
        let p = canon.to_string_lossy().to_string();
        if let Ok(out) = run_tool_output(
            "ffmpeg",
            &[
                "-v",
                "error",
                "-i",
                &p,
                "-map",
                "0:v:0",
                "-frames:v",
                "1",
                "-vf",
                "scale='min(1280,iw)':-2",
                "-f",
                "image2pipe",
                "-vcodec",
                "mjpeg",
                "-",
            ],
        ) {
            if out.status.success() && !out.stdout.is_empty() {
                return tauri::http::Response::builder()
                    .status(200)
                    .header("Content-Type", "image/jpeg")
                    .header("Access-Control-Allow-Origin", "*")
                    .body(out.stdout)
                    .unwrap();
            }
        }
    }

    tauri::http::Response::builder()
        .status(415)
        .header("Access-Control-Allow-Origin", "*")
        .body(b"Preview unavailable".to_vec())
        .unwrap()
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("preview", |ctx, req| {
            handle_preview_protocol(ctx.app_handle(), req)
        })
        .setup(|app| {
            let db_path = resolve_db_path();
            let db = Arc::new(Database::open(&db_path)?);
            let tools = ToolAvailability::detect();
            let settings = db.get_settings().unwrap_or_default();

            let handle_for_sink = app.handle().clone();
            let sink = Arc::new(move |ev: AuditEvent| {
                // Mirror run progress onto the native Windows taskbar icon (like Little Taps).
                if let Some(win) = handle_for_sink.get_webview_window("main") {
                    match &ev {
                        AuditEvent::Progress { snapshot } if snapshot.running => {
                            let pct = if snapshot.total_files > 0 {
                                ((snapshot.checked_files * 100) / snapshot.total_files).min(100)
                            } else {
                                0
                            };
                            let status = if snapshot.error_count > 0 {
                                ProgressBarStatus::Error
                            } else {
                                ProgressBarStatus::Normal
                            };
                            let _ = win.set_progress_bar(ProgressBarState {
                                status: Some(status),
                                progress: Some(pct),
                            });
                        }
                        AuditEvent::RunFinished { .. } => {
                            // The taskbar button flashes until the window is looked at.
                            if !win.is_focused().unwrap_or(true) {
                                let _ = win.request_user_attention(Some(
                                    tauri::UserAttentionType::Informational,
                                ));
                            }
                            let _ = win.set_progress_bar(ProgressBarState {
                                status: Some(ProgressBarStatus::None),
                                progress: None,
                            });
                        }
                        _ => {}
                    }
                }
                let _ = handle_for_sink.emit("audit-event", &ev);
            });

            let runner = Arc::new(AuditRunner::new(Arc::clone(&db), tools, sink));

            let mut mica_ok = false;
            if let Some(win) = app.get_webview_window("main") {
                apply_window_theme(app.handle(), &settings.theme);
                #[cfg(target_os = "windows")]
                {
                    if win
                        .set_effects(EffectsBuilder::new().effect(Effect::Mica).build())
                        .is_ok()
                    {
                        mica_ok = true;
                    }
                }
                // It starts hidden, so it does not open in one place and jump to another.
                if let Some(place) = db.get_window_place() {
                    restore_window_place(&win, place);
                }
                let _ = win.show();
            }

            app.manage(AppState {
                runner,
                mica_enabled: AtomicBool::new(mica_ok),
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            save_settings,
            scan_inventory,
            start_run,
            stop_run,
            list_runs,
            get_run_detail,
            get_findings,
            export_csv_to_path,
            inspect_file,
            reveal_in_explorer,
            close_window,
        ])
        // The page asks before an audit is cut off.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.state::<AppState>().runner.get_snapshot().running {
                    api.prevent_close();
                    let _ = window.emit("close-asked", ());
                } else {
                    save_window_place(window);
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Trust Issues");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_files::TempDir;

    #[test]
    fn opens_a_finding_in_the_folder_its_run_read() {
        let dir = TempDir::new();
        let db = Database::open(&dir.path().join("audit.db")).unwrap();
        for name in ["old", "new"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
            std::fs::write(dir.path().join(name).join("a.jpg"), name).unwrap();
        }
        let root = |name: &str| dir.path().join(name).to_string_lossy().to_string();
        db.create_run("run", &root("old"), "tier1", &[], 0).unwrap();
        db.save_settings(&AppSettings {
            target_root: root("new"),
            ..AppSettings::default()
        })
        .unwrap();

        let path = resolve_run_path(&db, "run", "a.jpg").unwrap();

        assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
        assert!(resolve_run_path(&db, "run", "../new/a.jpg").is_err());
        assert!(resolve_run_path(&db, "other", "a.jpg").is_err());
    }
}
