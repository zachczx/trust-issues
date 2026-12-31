use crate::db::{AppSettings, Database, NewFinding, RunRecord};
use crate::media::{AuditTier, CheckConfig, ToolAvailability, check_file, classify_ext};
use anyhow::{Context, Result};
use chrono::Utc;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};
use uuid::Uuid;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderInventory {
    pub name: String,
    pub total_files: u64,
    pub photo_count: u64,
    pub video_count: u64,
    pub other_count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtInventory {
    pub ext: String,
    pub media_kind: String,
    pub count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveInventory {
    pub target_root: String,
    pub scanned_at: String,
    pub total_files: u64,
    pub total_bytes: u64,
    pub folders: Vec<FolderInventory>,
    pub extensions: Vec<ExtInventory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSnapshot {
    pub running: bool,
    pub run_id: Option<String>,
    pub tier: Option<String>,
    pub folders: Vec<String>,
    pub total_files: u64,
    pub checked_files: u64,
    pub ok_count: u64,
    pub warn_count: u64,
    pub error_count: u64,
    pub bytes_scanned: u64,
    pub current_file: Option<String>,
    pub files_per_sec: f64,
    pub mb_per_sec: f64,
    pub elapsed_secs: f64,
    pub eta_secs: Option<f64>,
}

impl Default for ActiveSnapshot {
    fn default() -> Self {
        Self {
            running: false,
            run_id: None,
            tier: None,
            folders: Vec::new(),
            total_files: 0,
            checked_files: 0,
            ok_count: 0,
            warn_count: 0,
            error_count: 0,
            bytes_scanned: 0,
            current_file: None,
            files_per_sec: 0.0,
            mb_per_sec: 0.0,
            elapsed_secs: 0.0,
            eta_secs: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AuditEvent {
    Progress {
        snapshot: ActiveSnapshot,
    },
    Log {
        ts: String,
        level: String,
        message: String,
    },
    Finding {
        run_id: String,
        rel_path: String,
        folder: String,
        status: String,
        code: String,
        message: String,
    },
    RunFinished {
        run_id: String,
        status: String,
        ok_count: u64,
        warn_count: u64,
        error_count: u64,
        checked_files: u64,
    },
}

pub type EventSink = Arc<dyn Fn(AuditEvent) + Send + Sync>;

pub struct AuditRunner {
    pub db: Arc<Database>,
    pub tools: ToolAvailability,
    sink: EventSink,
    pub snapshot: Arc<Mutex<ActiveSnapshot>>,
    pub cached_inventory: Arc<Mutex<Option<ArchiveInventory>>>,
    cancel_flag: Arc<AtomicBool>,
    is_running: Arc<AtomicBool>,
}

impl AuditRunner {
    pub fn new(db: Arc<Database>, tools: ToolAvailability, sink: EventSink) -> Self {
        Self {
            db,
            tools,
            sink,
            snapshot: Arc::new(Mutex::new(ActiveSnapshot::default())),
            cached_inventory: Arc::new(Mutex::new(None)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            is_running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn get_snapshot(&self) -> ActiveSnapshot {
        self.snapshot.lock().unwrap().clone()
    }

    pub fn stop(&self) -> bool {
        if self.is_running.load(Ordering::SeqCst) {
            self.cancel_flag.store(true, Ordering::SeqCst);
            (self.sink)(AuditEvent::Log {
                ts: Utc::now().to_rfc3339(),
                level: "warn".to_string(),
                message: "Stop requested — finishing active files and saving checkpoint..."
                    .to_string(),
            });
            true
        } else {
            false
        }
    }

    /// Fast, strictly read-only metadata inventory of the target archive.
    pub fn scan_inventory(&self, target_root: &str) -> Result<ArchiveInventory> {
        let root = PathBuf::from(target_root);
        if !root.exists() || !root.is_dir() {
            anyhow::bail!("Target folder does not exist or is not a directory: {target_root}");
        }

        let mut folder_map: BTreeMap<String, FolderInventory> = BTreeMap::new();
        let mut ext_map: BTreeMap<String, ExtInventory> = BTreeMap::new();
        let mut total_files = 0u64;
        let mut total_bytes = 0u64;

        for entry in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let rel = entry.path().strip_prefix(&root).unwrap_or(entry.path());
            let top_folder = top_level_folder(rel);
            let ext = normalized_ext(entry.path());
            let kind = classify_ext(&ext);

            total_files += 1;
            total_bytes += size;

            let f_entry = folder_map
                .entry(top_folder.clone())
                .or_insert_with(|| FolderInventory {
                    name: top_folder,
                    total_files: 0,
                    photo_count: 0,
                    video_count: 0,
                    other_count: 0,
                    total_bytes: 0,
                });
            f_entry.total_files += 1;
            f_entry.total_bytes += size;
            match kind {
                "photo" => f_entry.photo_count += 1,
                "video" => f_entry.video_count += 1,
                _ => f_entry.other_count += 1,
            }

            let e_entry = ext_map.entry(ext.clone()).or_insert_with(|| ExtInventory {
                ext,
                media_kind: kind.to_string(),
                count: 0,
                total_bytes: 0,
            });
            e_entry.count += 1;
            e_entry.total_bytes += size;
        }

        let mut extensions: Vec<ExtInventory> = ext_map.into_values().collect();
        extensions.sort_by(|a, b| b.count.cmp(&a.count));

        let inv = ArchiveInventory {
            target_root: target_root.to_string(),
            scanned_at: Utc::now().to_rfc3339(),
            total_files,
            total_bytes,
            folders: folder_map.into_values().collect(),
            extensions,
        };
        *self.cached_inventory.lock().unwrap() = Some(inv.clone());
        Ok(inv)
    }

    pub fn start_audit(
        self: &Arc<Self>,
        settings: AppSettings,
        tier: AuditTier,
        selected_folders: Vec<String>,
        resume_run_id: Option<String>,
    ) -> Result<RunRecord> {
        if self
            .is_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            anyhow::bail!("An audit is already running");
        }
        self.cancel_flag.store(false, Ordering::SeqCst);

        let root = PathBuf::from(&settings.target_root);
        if !root.exists() || !root.is_dir() {
            self.is_running.store(false, Ordering::SeqCst);
            anyhow::bail!("Target folder not found: {}", settings.target_root);
        }

        let (run_record, already_checked, effective_tier, effective_folders) =
            if let Some(ref rid) = resume_run_id {
                let existing = self
                    .db
                    .get_run(rid)?
                    .with_context(|| format!("Run {rid} not found"))?;
                let checked = self.db.checked_paths_for_run(rid)?;
                let parsed_tier = AuditTier::parse(&existing.tier);
                let folders = existing.folders.clone();
                (existing, checked, parsed_tier, folders)
            } else {
                let rid = Uuid::new_v4().to_string();
                let rec = self.db.create_run(
                    &rid,
                    &settings.target_root,
                    tier.as_str(),
                    &selected_folders,
                    0,
                )?;
                (rec, HashSet::new(), tier, selected_folders)
            };

        let run_id = run_record.id.clone();
        let initial_ok = run_record.ok_count;
        let initial_warn = run_record.warn_count;
        let initial_err = run_record.error_count;
        let initial_checked = run_record.checked_files;
        let initial_bytes = run_record.bytes_scanned;

        let runner_bg = Arc::clone(self);
        std::thread::spawn(move || {
            runner_bg.execute_audit_blocking(
                run_id,
                settings,
                effective_tier,
                effective_folders,
                already_checked,
                initial_checked,
                initial_ok,
                initial_warn,
                initial_err,
                initial_bytes,
            );
        });

        Ok(run_record)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_audit_blocking(
        &self,
        run_id: String,
        settings: AppSettings,
        tier: AuditTier,
        selected_folders: Vec<String>,
        already_checked: HashSet<String>,
        initial_checked: u64,
        initial_ok: u64,
        initial_warn: u64,
        initial_err: u64,
        initial_bytes: u64,
    ) {
        let root = PathBuf::from(&settings.target_root);
        let folder_filter: HashSet<String> = selected_folders.iter().cloned().collect();
        let filter_active = !folder_filter.is_empty();

        self.emit_log(
            &run_id,
            "info",
            &format!(
                "Enumerating files in {} ({}, {} workers, read-only)...",
                settings.target_root,
                tier.as_str(),
                settings.concurrency.clamp(1, 8)
            ),
        );

        struct FileWork {
            abs_path: PathBuf,
            rel_path: String,
            folder: String,
            ext: String,
            media_kind: String,
            size_bytes: u64,
            mtime_unix: i64,
        }

        let mut all_files: Vec<FileWork> = Vec::new();
        for entry in WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_map(|e| e.ok())
        {
            if self.cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let rel = match entry.path().strip_prefix(&root) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let folder = top_level_folder(rel);
            if filter_active && !folder_filter.contains(&folder) {
                continue;
            }
            let rel_str = rel.to_string_lossy().replace('/', "\\");
            let meta = entry.metadata().ok();
            let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime_unix = meta
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let ext = normalized_ext(entry.path());
            let media_kind = classify_ext(&ext).to_string();

            all_files.push(FileWork {
                abs_path: entry.path().to_path_buf(),
                rel_path: rel_str,
                folder,
                ext,
                media_kind,
                size_bytes,
                mtime_unix,
            });
        }

        // Deterministic folder-by-folder order (friendly for spinning HDD seek locality)
        all_files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let total_files = all_files.len() as u64;
        let _ = self.db.mark_run_running(&run_id, total_files);

        let pending: Vec<FileWork> = all_files
            .into_iter()
            .filter(|f| !already_checked.contains(&f.rel_path))
            .collect();

        let skipped = already_checked.len() as u64;
        if skipped > 0 {
            self.emit_log(
                &run_id,
                "info",
                &format!(
                    "Resuming run: {skipped} already checked, {} remaining",
                    pending.len()
                ),
            );
        } else {
            self.emit_log(
                &run_id,
                "info",
                &format!("Found {total_files} files to audit ({})", tier.as_str()),
            );
        }

        let started = Instant::now();
        let checked_counter = Arc::new(AtomicU64::new(initial_checked));
        let ok_counter = Arc::new(AtomicU64::new(initial_ok));
        let warn_counter = Arc::new(AtomicU64::new(initial_warn));
        let err_counter = Arc::new(AtomicU64::new(initial_err));
        let bytes_counter = Arc::new(AtomicU64::new(initial_bytes));
        let session_checked = Arc::new(AtomicU64::new(0));
        let session_bytes = Arc::new(AtomicU64::new(0));
        let last_emit = Arc::new(Mutex::new(Instant::now()));
        let batch_buf: Arc<Mutex<Vec<NewFinding>>> = Arc::new(Mutex::new(Vec::with_capacity(64)));

        let cfg = CheckConfig {
            tier,
            tiny_photo_bytes: settings.tiny_photo_bytes,
            tiny_video_bytes: settings.tiny_video_bytes,
            tools: self.tools.clone(),
        };

        let workers = settings.concurrency.clamp(1, 8);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .unwrap();

        let cancel = Arc::clone(&self.cancel_flag);
        let db = Arc::clone(&self.db);
        let sink = Arc::clone(&self.sink);
        let snapshot_lock = Arc::clone(&self.snapshot);
        let run_id_ref = run_id.clone();
        let folders_ref = selected_folders.clone();

        {
            let mut snap = snapshot_lock.lock().unwrap();
            *snap = ActiveSnapshot {
                running: true,
                run_id: Some(run_id.clone()),
                tier: Some(tier.as_str().to_string()),
                folders: selected_folders.clone(),
                total_files,
                checked_files: initial_checked,
                ok_count: initial_ok,
                warn_count: initial_warn,
                error_count: initial_err,
                bytes_scanned: initial_bytes,
                current_file: None,
                files_per_sec: 0.0,
                mb_per_sec: 0.0,
                elapsed_secs: 0.0,
                eta_secs: None,
            };
            (sink)(AuditEvent::Progress {
                snapshot: snap.clone(),
            });
        }

        pool.install(|| {
            pending.par_iter().for_each(|item| {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }

                let res = check_file(&item.abs_path, &item.ext, item.size_bytes, &cfg);
                let checked = checked_counter.fetch_add(1, Ordering::Relaxed) + 1;
                let s_checked = session_checked.fetch_add(1, Ordering::Relaxed) + 1;
                let bytes =
                    bytes_counter.fetch_add(item.size_bytes, Ordering::Relaxed) + item.size_bytes;
                let s_bytes =
                    session_bytes.fetch_add(item.size_bytes, Ordering::Relaxed) + item.size_bytes;

                match res.status.as_str() {
                    "ok" => {
                        ok_counter.fetch_add(1, Ordering::Relaxed);
                    }
                    "warn" => {
                        warn_counter.fetch_add(1, Ordering::Relaxed);
                    }
                    _ => {
                        err_counter.fetch_add(1, Ordering::Relaxed);
                    }
                }

                if res.status != "ok" {
                    (sink)(AuditEvent::Finding {
                        run_id: run_id_ref.clone(),
                        rel_path: item.rel_path.clone(),
                        folder: item.folder.clone(),
                        status: res.status.clone(),
                        code: res.code.clone(),
                        message: res.message.clone(),
                    });
                    let _ = db.append_log(
                        &run_id_ref,
                        &res.status,
                        &format!("{} — {} ({})", item.rel_path, res.message, res.code),
                    );
                    (sink)(AuditEvent::Log {
                        ts: Utc::now().to_rfc3339(),
                        level: res.status.clone(),
                        message: format!("{} — {} ({})", item.rel_path, res.message, res.code),
                    });
                }

                let finding = NewFinding {
                    rel_path: item.rel_path.clone(),
                    folder: item.folder.clone(),
                    ext: item.ext.clone(),
                    media_kind: item.media_kind.clone(),
                    size_bytes: item.size_bytes,
                    mtime_unix: item.mtime_unix,
                    status: res.status,
                    code: res.code,
                    message: res.message,
                    details_json: res.details_json,
                };

                let flush_batch = {
                    let mut buf = batch_buf.lock().unwrap();
                    buf.push(finding);
                    if buf.len() >= 100 {
                        Some(std::mem::take(&mut *buf))
                    } else {
                        None
                    }
                };
                if let Some(batch) = flush_batch {
                    let _ = db.insert_findings_batch(&run_id_ref, &batch);
                    let _ = db.update_run_progress(
                        &run_id_ref,
                        checked,
                        ok_counter.load(Ordering::Relaxed),
                        warn_counter.load(Ordering::Relaxed),
                        err_counter.load(Ordering::Relaxed),
                        bytes,
                    );
                }

                let should_emit = {
                    let mut last = last_emit.lock().unwrap();
                    if last.elapsed().as_millis() >= 220 {
                        *last = Instant::now();
                        true
                    } else {
                        false
                    }
                };
                if should_emit {
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    let fps = s_checked as f64 / elapsed;
                    let mbps = (s_bytes as f64 / (1024.0 * 1024.0)) / elapsed;
                    let remaining = total_files.saturating_sub(checked);
                    let eta = if fps > 0.05 && remaining > 0 {
                        Some(remaining as f64 / fps)
                    } else {
                        None
                    };
                    let snap = ActiveSnapshot {
                        running: true,
                        run_id: Some(run_id_ref.clone()),
                        tier: Some(tier.as_str().to_string()),
                        folders: folders_ref.clone(),
                        total_files,
                        checked_files: checked,
                        ok_count: ok_counter.load(Ordering::Relaxed),
                        warn_count: warn_counter.load(Ordering::Relaxed),
                        error_count: err_counter.load(Ordering::Relaxed),
                        bytes_scanned: bytes,
                        current_file: Some(item.rel_path.clone()),
                        files_per_sec: fps,
                        mb_per_sec: mbps,
                        elapsed_secs: elapsed,
                        eta_secs: eta,
                    };
                    *snapshot_lock.lock().unwrap() = snap.clone();
                    (sink)(AuditEvent::Progress { snapshot: snap });
                }
            });
        });

        let leftover = {
            let mut buf = batch_buf.lock().unwrap();
            std::mem::take(&mut *buf)
        };
        if !leftover.is_empty() {
            let _ = self.db.insert_findings_batch(&run_id, &leftover);
        }

        let final_checked = checked_counter.load(Ordering::Relaxed);
        let final_ok = ok_counter.load(Ordering::Relaxed);
        let final_warn = warn_counter.load(Ordering::Relaxed);
        let final_err = err_counter.load(Ordering::Relaxed);
        let final_bytes = bytes_counter.load(Ordering::Relaxed);

        let _ = self.db.update_run_progress(
            &run_id,
            final_checked,
            final_ok,
            final_warn,
            final_err,
            final_bytes,
        );

        let final_status = if self.cancel_flag.load(Ordering::SeqCst) {
            "stopped"
        } else {
            "completed"
        };
        let _ = self.db.finish_run(&run_id, final_status, None);

        self.emit_log(
            &run_id,
            if final_err > 0 {
                "error"
            } else if final_warn > 0 {
                "warn"
            } else {
                "ok"
            },
            &format!(
                "Audit {} — {} checked ({} healthy, {} warnings, {} errors) in {:.1}s",
                final_status,
                final_checked,
                final_ok,
                final_warn,
                final_err,
                started.elapsed().as_secs_f64()
            ),
        );

        let elapsed = started.elapsed().as_secs_f64();
        let final_snap = ActiveSnapshot {
            running: false,
            run_id: Some(run_id.clone()),
            tier: Some(tier.as_str().to_string()),
            folders: selected_folders,
            total_files,
            checked_files: final_checked,
            ok_count: final_ok,
            warn_count: final_warn,
            error_count: final_err,
            bytes_scanned: final_bytes,
            current_file: None,
            files_per_sec: if elapsed > 0.0 {
                session_checked.load(Ordering::Relaxed) as f64 / elapsed
            } else {
                0.0
            },
            mb_per_sec: if elapsed > 0.0 {
                (session_bytes.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)) / elapsed
            } else {
                0.0
            },
            elapsed_secs: elapsed,
            eta_secs: Some(0.0),
        };
        *self.snapshot.lock().unwrap() = final_snap.clone();
        self.is_running.store(false, Ordering::SeqCst);

        (self.sink)(AuditEvent::Progress {
            snapshot: final_snap,
        });
        (self.sink)(AuditEvent::RunFinished {
            run_id,
            status: final_status.to_string(),
            ok_count: final_ok,
            warn_count: final_warn,
            error_count: final_err,
            checked_files: final_checked,
        });
    }

    fn emit_log(&self, run_id: &str, level: &str, message: &str) {
        let _ = self.db.append_log(run_id, level, message);
        (self.sink)(AuditEvent::Log {
            ts: Utc::now().to_rfc3339(),
            level: level.to_string(),
            message: message.to_string(),
        });
    }
}

fn top_level_folder(rel: &Path) -> String {
    let mut comps = rel.components();
    let first = comps
        .next()
        .map(|c| c.as_os_str().to_string_lossy().to_string());
    let has_more = comps.next().is_some();
    match (first, has_more) {
        (Some(name), true) => name,
        _ => "(root)".to_string(),
    }
}

fn normalized_ext(path: &Path) -> String {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default()
}
