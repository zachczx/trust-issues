use crate::db::{AppSettings, Database, NewFinding, RunRecord, RunTotals};
use crate::media::{AuditTier, CheckConfig, CheckResult, ToolAvailability, check_file, media_kind};
use anyhow::{Context, Result};
use chrono::Utc;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::panic::AssertUnwindSafe;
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
    pub unverified_count: u64,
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
            unverified_count: 0,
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
        unverified_count: u64,
        checked_files: u64,
    },
}

/// Holds the one run slot. Dropping it frees the slot, also when a run fails to
/// start or panics, so the app never stays stuck on a run that is gone.
struct RunSlot {
    is_running: Arc<AtomicBool>,
    snapshot: Arc<Mutex<ActiveSnapshot>>,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        if let Ok(mut snapshot) = self.snapshot.lock() {
            snapshot.running = false;
        }
        self.is_running.store(false, Ordering::SeqCst);
    }
}

struct FileWork {
    abs_path: PathBuf,
    rel_path: String,
    folder: String,
    ext: String,
    media_kind: String,
    size_bytes: u64,
    mtime_unix: i64,
    /// Why the file or folder could not be read while listing the archive.
    unreadable: Option<String>,
}

impl FileWork {
    /// Something the listing could not get into. A folder stands for all the
    /// files in it, which are not known.
    fn unreadable(root: &Path, path: &Path, kind: &str, reason: String) -> Self {
        let rel = path.strip_prefix(root).unwrap_or(path);
        let folder = if kind == "folder" {
            top_level_folder(&rel.join("_"))
        } else {
            top_level_folder(rel)
        };
        Self {
            abs_path: path.to_path_buf(),
            rel_path: rel.to_string_lossy().replace('/', "\\"),
            folder,
            ext: if kind == "folder" {
                String::new()
            } else {
                normalized_ext(path)
            },
            media_kind: kind.to_string(),
            size_bytes: 0,
            mtime_unix: 0,
            unreadable: Some(reason),
        }
    }

    fn check(&self, cfg: &CheckConfig) -> CheckResult {
        if let Some(reason) = &self.unreadable {
            let what = if self.media_kind == "folder" {
                "Folder could not be read, so nothing in it was checked"
            } else {
                "File could not be read"
            };
            return CheckResult::unverified(
                "unreadable",
                format!("{what}: {reason}"),
                json!({ "os_error": reason }),
            );
        }
        // A decoder that panics on a file must not end the run.
        std::panic::catch_unwind(AssertUnwindSafe(|| {
            check_file(&self.abs_path, &self.ext, self.size_bytes, cfg)
        }))
        .unwrap_or_else(|_| {
            CheckResult::unverified(
                "check_crashed",
                "The decoder crashed on this file, so it may be damaged",
                json!({}),
            )
        })
    }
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
        // By kind too, since some extensions have two meanings.
        let mut ext_map: BTreeMap<(String, &str), ExtInventory> = BTreeMap::new();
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
            let kind = media_kind(entry.path(), &ext, size);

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

            let e_entry = ext_map
                .entry((ext.clone(), kind))
                .or_insert_with(|| ExtInventory {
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
        let slot = RunSlot {
            is_running: Arc::clone(&self.is_running),
            snapshot: Arc::clone(&self.snapshot),
        };
        self.cancel_flag.store(false, Ordering::SeqCst);

        // A resumed run goes on in the folder it started in, whatever is chosen now.
        let resumed = match &resume_run_id {
            Some(rid) => Some(
                self.db
                    .get_run(rid)?
                    .with_context(|| format!("Run {rid} not found"))?,
            ),
            None => None,
        };
        let target_root = resumed
            .as_ref()
            .map_or(&settings.target_root, |run| &run.target_root)
            .clone();
        if !Path::new(&target_root).is_dir() {
            anyhow::bail!("Target folder not found: {target_root}");
        }

        let (run_record, already_checked, totals) = match resumed {
            Some(run) => {
                self.db.forget_unverified(&run.id)?;
                let checked = self.db.checked_paths_for_run(&run.id)?;
                let totals = self.db.saved_totals(&run.id)?;
                (run, checked, totals)
            }
            None => {
                let rid = Uuid::new_v4().to_string();
                let run =
                    self.db
                        .create_run(&rid, &target_root, tier.as_str(), &selected_folders, 0)?;
                (run, HashSet::new(), RunTotals::default())
            }
        };

        let runner_bg = Arc::clone(self);
        let run = run_record.clone();
        std::thread::spawn(move || {
            runner_bg.execute_audit_blocking(run, settings, already_checked, totals, slot);
        });

        Ok(run_record)
    }

    fn execute_audit_blocking(
        &self,
        run: RunRecord,
        settings: AppSettings,
        already_checked: HashSet<String>,
        initial: RunTotals,
        slot: RunSlot,
    ) {
        let run_id = run.id;
        let tier = AuditTier::parse(&run.tier);
        let selected_folders = run.folders;
        let root = PathBuf::from(&run.target_root);
        let folder_filter: HashSet<String> = selected_folders.iter().cloned().collect();
        let filter_active = !folder_filter.is_empty();

        self.emit_log(
            &run_id,
            "info",
            &format!(
                "Enumerating files in {} ({}, {} workers, read-only)...",
                run.target_root,
                tier.as_str(),
                settings.concurrency.clamp(1, 8)
            ),
        );

        let mut all_files: Vec<FileWork> = Vec::new();
        for entry in WalkDir::new(&root).follow_links(false) {
            if self.cancel_flag.load(Ordering::Relaxed) {
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    let path = e.path().unwrap_or(&root).to_path_buf();
                    let work = FileWork::unreadable(&root, &path, "folder", e.to_string());
                    if !filter_active || folder_filter.contains(&work.folder) {
                        all_files.push(work);
                    }
                    continue;
                }
            };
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
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) => {
                    all_files.push(FileWork::unreadable(
                        &root,
                        entry.path(),
                        media_kind(entry.path(), &normalized_ext(entry.path()), 0),
                        e.to_string(),
                    ));
                    continue;
                }
            };
            let size_bytes = meta.len();
            let mtime_unix = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let ext = normalized_ext(entry.path());
            let media_kind = media_kind(entry.path(), &ext, size_bytes).to_string();

            all_files.push(FileWork {
                abs_path: entry.path().to_path_buf(),
                rel_path: rel_str,
                folder,
                ext,
                media_kind,
                size_bytes,
                mtime_unix,
                unreadable: None,
            });
        }

        // Deterministic folder-by-folder order (friendly for spinning HDD seek locality)
        all_files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let pending: Vec<FileWork> = all_files
            .into_iter()
            .filter(|f| !already_checked.contains(&f.rel_path))
            .collect();
        // A resumed run may have checked files that are gone by now.
        let total_files = (already_checked.len() + pending.len()) as u64;
        // Set when results cannot be saved. The run then stops, since going on would
        // check files and lose what it found.
        let save_error: Mutex<Option<String>> = Mutex::new(None);
        let abort = AtomicBool::new(false);
        let saved = |result: anyhow::Result<()>| {
            if let Err(e) = result {
                abort.store(true, Ordering::SeqCst);
                save_error.lock().unwrap().get_or_insert(e.to_string());
            }
        };
        saved(self.db.mark_run_running(&run_id, total_files));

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

        let pending_bytes: u64 = pending.iter().map(|f| f.size_bytes).sum();
        let started = Instant::now();
        let checked_counter = Arc::new(AtomicU64::new(initial.checked));
        let ok_counter = Arc::new(AtomicU64::new(initial.ok));
        let warn_counter = Arc::new(AtomicU64::new(initial.warn));
        let err_counter = Arc::new(AtomicU64::new(initial.error));
        let unverified_counter = Arc::new(AtomicU64::new(initial.unverified));
        let bytes_counter = Arc::new(AtomicU64::new(initial.bytes));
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
        let totals_now = || RunTotals {
            checked: checked_counter.load(Ordering::Relaxed),
            ok: ok_counter.load(Ordering::Relaxed),
            warn: warn_counter.load(Ordering::Relaxed),
            error: err_counter.load(Ordering::Relaxed),
            unverified: unverified_counter.load(Ordering::Relaxed),
            bytes: bytes_counter.load(Ordering::Relaxed),
        };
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
                checked_files: initial.checked,
                ok_count: initial.ok,
                warn_count: initial.warn,
                error_count: initial.error,
                unverified_count: initial.unverified,
                bytes_scanned: initial.bytes,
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
                if cancel.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed) {
                    return;
                }

                let res = item.check(&cfg);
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
                    "unverified" => {
                        unverified_counter.fetch_add(1, Ordering::Relaxed);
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
                    saved(db.insert_findings_batch(&run_id_ref, &batch));
                    saved(db.update_run_progress(&run_id_ref, &totals_now()));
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
                    let eta = time_left(
                        tier,
                        elapsed,
                        (s_checked, remaining),
                        (s_bytes, pending_bytes.saturating_sub(s_bytes)),
                    );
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
                        unverified_count: unverified_counter.load(Ordering::Relaxed),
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
            saved(self.db.insert_findings_batch(&run_id, &leftover));
        }

        // Count what was saved, so the result never claims more than is on record.
        let totals = self.db.saved_totals(&run_id).unwrap_or_else(|e| {
            saved(Err(e));
            totals_now()
        });
        saved(self.db.update_run_progress(&run_id, &totals));
        let note = save_error
            .lock()
            .unwrap()
            .take()
            .map(|e| format!("Results could not be saved, so the audit stopped: {e}"));

        let final_status = if note.is_some() || self.cancel_flag.load(Ordering::SeqCst) {
            "stopped"
        } else {
            "completed"
        };
        let _ = self.db.finish_run(&run_id, final_status, note.as_deref());
        if let Some(note) = &note {
            self.emit_log(&run_id, "error", note);
        }

        self.emit_log(
            &run_id,
            if totals.error > 0 {
                "error"
            } else if totals.warn > 0 || totals.unverified > 0 {
                "warn"
            } else if totals.checked == 0 {
                "info"
            } else {
                "ok"
            },
            &format!(
                "Audit {} — {} checked ({} healthy, {} warnings, {} errors, {} not fully checked) in {:.1}s",
                final_status,
                totals.checked,
                totals.ok,
                totals.warn,
                totals.error,
                totals.unverified,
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
            checked_files: totals.checked,
            ok_count: totals.ok,
            warn_count: totals.warn,
            error_count: totals.error,
            unverified_count: totals.unverified,
            bytes_scanned: totals.bytes,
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
        drop(slot);

        (self.sink)(AuditEvent::Progress {
            snapshot: final_snap,
        });
        (self.sink)(AuditEvent::RunFinished {
            run_id,
            status: final_status.to_string(),
            ok_count: totals.ok,
            warn_count: totals.warn,
            error_count: totals.error,
            unverified_count: totals.unverified,
            checked_files: totals.checked,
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

/// Seconds left, from what is done and what is left in files and in bytes. Past
/// tier 1 whole files are read, so the slower of the two counts: an archive that
/// ends with its videos is not nearly done when most of its files are.
fn time_left(tier: AuditTier, elapsed: f64, files: (u64, u64), bytes: (u64, u64)) -> Option<f64> {
    // The first files say little about the rest.
    if elapsed < 10.0 || files.0 < 5 || files.1 == 0 {
        return None;
    }
    let left = |(done, left): (u64, u64)| elapsed * left as f64 / done.max(1) as f64;
    Some(if tier == AuditTier::Tier1 {
        left(files)
    } else {
        left(files).max(left(bytes))
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{FindingRecord, FindingsQuery};
    use crate::test_files::{TempDir, noisy_jpeg};
    use std::time::Duration;

    fn runner(dir: &TempDir) -> Arc<AuditRunner> {
        let db = Arc::new(Database::open(&dir.path().join("audit.db")).unwrap());
        let tools = ToolAvailability {
            ffmpeg: false,
            ffprobe: false,
            magick: false,
            exiftool: false,
        };
        Arc::new(AuditRunner::new(db, tools, Arc::new(|_| {})))
    }

    fn archive(dir: &TempDir, name: &str, files: &[&str]) -> PathBuf {
        let root = dir.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        for file in files {
            std::fs::write(root.join(file), noisy_jpeg()).unwrap();
        }
        root
    }

    fn settings(root: &Path) -> AppSettings {
        AppSettings {
            target_root: root.to_string_lossy().to_string(),
            ..AppSettings::default()
        }
    }

    fn wait(runner: &AuditRunner, run_id: &str) -> RunRecord {
        for _ in 0..1000 {
            if !runner.is_running.load(Ordering::SeqCst) {
                return runner.db.get_run(run_id).unwrap().unwrap();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the run did not end");
    }

    fn audit(runner: &Arc<AuditRunner>, root: &Path, resume: Option<String>) -> RunRecord {
        let run = runner
            .start_audit(settings(root), AuditTier::Tier2, Vec::new(), resume)
            .unwrap();
        wait(runner, &run.id)
    }

    fn findings(runner: &AuditRunner, run_id: &str) -> Vec<FindingRecord> {
        let all = FindingsQuery {
            status: None,
            folder: None,
            ext: None,
            code: None,
            q: None,
            limit: None,
            offset: None,
        };
        runner.db.query_findings(run_id, &all).unwrap().items
    }

    #[test]
    fn the_time_left_counts_what_is_still_to_read() {
        // Half the files are done, but the videos that are left are most of the bytes.
        let (files, bytes) = ((100, 100), (1_000, 99_000));
        assert_eq!(time_left(AuditTier::Tier1, 20.0, files, bytes), Some(20.0));
        assert_eq!(
            time_left(AuditTier::Tier2, 20.0, files, bytes),
            Some(1980.0)
        );
        assert_eq!(time_left(AuditTier::Tier2, 5.0, files, bytes), None);
        assert_eq!(time_left(AuditTier::Tier2, 20.0, (200, 0), (9, 0)), None);
    }

    #[test]
    fn resumes_in_the_folder_the_run_started_in() {
        let dir = TempDir::new();
        let runner = runner(&dir);
        let first = archive(&dir, "first", &["a.jpg", "b.jpg"]);
        let second = archive(&dir, "second", &["x.jpg"]);
        let run = audit(&runner, &first, None);
        std::fs::write(first.join("c.jpg"), noisy_jpeg()).unwrap();

        let resumed = audit(&runner, &second, Some(run.id.clone()));

        assert_eq!((resumed.checked_files, resumed.total_files), (3, 3));
        assert!(
            findings(&runner, &run.id)
                .iter()
                .all(|f| f.rel_path != "x.jpg")
        );
    }

    #[test]
    fn resuming_tries_again_what_could_not_be_checked() {
        let dir = TempDir::new();
        let runner = runner(&dir);
        let root = archive(&dir, "root", &["a.jpg"]);
        let run = audit(&runner, &root, None);
        let gone = NewFinding {
            rel_path: "locked".into(),
            folder: "locked".into(),
            ext: String::new(),
            media_kind: "folder".into(),
            size_bytes: 0,
            mtime_unix: 0,
            status: "unverified".into(),
            code: "unreadable".into(),
            message: String::new(),
            details_json: "{}".into(),
        };
        runner.db.insert_findings_batch(&run.id, &[gone]).unwrap();
        assert_eq!(runner.db.saved_totals(&run.id).unwrap().unverified, 1);

        let resumed = audit(&runner, &root, Some(run.id));

        assert_eq!((resumed.checked_files, resumed.total_files), (1, 1));
        assert_eq!(resumed.unverified_count, 0);
    }

    #[test]
    fn a_run_that_cannot_start_frees_the_slot() {
        let dir = TempDir::new();
        let runner = runner(&dir);
        let root = archive(&dir, "root", &["a.jpg"]);
        let start = |root: &Path, resume| {
            runner.start_audit(settings(root), AuditTier::Tier1, Vec::new(), resume)
        };
        assert!(start(&root, Some("no such run".into())).is_err());
        assert!(start(&dir.path().join("missing"), None).is_err());
        assert_eq!(audit(&runner, &root, None).ok_count, 1);
    }

    #[test]
    fn stops_when_results_cannot_be_saved() {
        let dir = TempDir::new();
        let runner = runner(&dir);
        let root = archive(&dir, "root", &["a.jpg"]);
        let other = rusqlite::Connection::open(&runner.db.path).unwrap();
        other
            .execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON findings
                 BEGIN SELECT RAISE(ABORT, 'disk is full'); END;",
            )
            .unwrap();

        let run = audit(&runner, &root, None);

        assert_eq!((run.status.as_str(), run.checked_files), ("stopped", 0));
        assert!(run.notes.unwrap().contains("disk is full"));

        other.execute_batch("DROP TRIGGER full;").unwrap();
        let resumed = audit(&runner, &root, Some(run.id));
        assert_eq!(
            (resumed.status.as_str(), resumed.ok_count),
            ("completed", 1)
        );
        assert_eq!(resumed.notes, None);
    }

    /// Takes away the right to list a folder, and gives it back at the end.
    #[cfg(windows)]
    struct Denied(PathBuf);

    #[cfg(windows)]
    impl Denied {
        fn icacls(&self, args: [&str; 2]) {
            let out = std::process::Command::new("icacls")
                .arg(&self.0)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
    }

    #[cfg(windows)]
    impl Drop for Denied {
        fn drop(&mut self) {
            self.icacls(["/remove:d", "*S-1-1-0"]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn reports_a_folder_it_cannot_read() {
        let dir = TempDir::new();
        let runner = runner(&dir);
        let root = archive(&dir, "root", &["a.jpg"]);
        archive(&dir, "root/locked", &["secret.jpg"]);
        let denied = Denied(root.join("locked"));
        denied.icacls(["/deny", "*S-1-1-0:(RD)"]);

        let run = audit(&runner, &root, None);

        assert_eq!((run.ok_count, run.unverified_count), (1, 1));
        let found = findings(&runner, &run.id);
        assert_eq!(
            (found[0].rel_path.as_str(), found[0].code.as_str()),
            ("locked", "unreadable")
        );
        assert_eq!(found[0].folder, "locked");
    }
}
