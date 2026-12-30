use crate::state::AppState;
use av_core::pathnorm::normalize_path;
use av_db::pool::DbPool;
use av_db::repo::{get_setting, now_iso};
use notify::event::ModifyKind;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::sync::{mpsc, watch};

const WATCH_KEY: &str = "watch_paths";
const MAX_DEPTH: usize = 3;
const DEFAULT_STABILITY: Duration = Duration::from_millis(2500);
const DEFAULT_POLL: Duration = Duration::from_millis(500);

const ARCHIVE_EXTS: &[&str] = &["zip", "7z", "rar", "unitypackage"];
const TEMP_EXTS: &[&str] = &[
    "crdownload",
    "part",
    "tmp",
    "downloading",
    "opdownload",
    "aria2",
    "partial",
];

pub fn parse_enabled_watch_paths(db: &DbPool) -> Vec<PathBuf> {
    let raw = match get_setting(db, WATCH_KEY) {
        Ok(Some(s)) => s,
        _ => return Vec::new(),
    };
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for entry in arr {
        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !enabled {
            continue;
        }
        let Some(p) = entry.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        let trimmed = p.trim();
        if trimmed.is_empty() {
            continue;
        }
        let pb = PathBuf::from(trimmed);
        if !pb.exists() || !pb.is_dir() {
            continue;
        }
        let key = normalize_path(trimmed);
        if seen.insert(key) {
            out.push(pb);
        }
    }
    out
}

pub fn is_watchable_archive(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.starts_with("~$") {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let low = ext.to_ascii_lowercase();
    if TEMP_EXTS.contains(&low.as_str()) {
        return false;
    }
    ARCHIVE_EXTS.contains(&low.as_str())
}

fn within_max_depth(root: &Path, candidate: &Path) -> bool {
    let Ok(rel) = candidate.strip_prefix(root) else {
        return false;
    };
    // depth 0 = file directly in root (1 component); depth 3 = 4 components
    rel.components().count() <= MAX_DEPTH + 1
}

async fn wait_for_stable_file(
    path: &Path,
    stability: Duration,
    poll: Duration,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    let mut last_sig: Option<(u64, Option<SystemTime>)> = None;
    let mut stable_for = Duration::ZERO;
    let max_wait = Duration::from_secs(120);
    let mut elapsed = Duration::ZERO;

    loop {
        if *shutdown_rx.borrow() {
            return false;
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                let len = meta.len();
                let modified = meta.modified().ok();
                if len > 0 {
                    let sig = (len, modified);
                    if last_sig == Some(sig) {
                        stable_for += poll;
                        if stable_for >= stability {
                            return true;
                        }
                    } else {
                        last_sig = Some(sig);
                        stable_for = Duration::ZERO;
                    }
                }
            }
            Ok(_) => return false,
            Err(_) => {
                if elapsed >= Duration::from_secs(3) {
                    return false;
                }
            }
        }
        if elapsed >= max_wait {
            return last_sig.is_some();
        }
        tokio::select! {
            _ = tokio::time::sleep(poll) => {
                elapsed += poll;
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    return false;
                }
            }
        }
    }
}

pub fn enqueue_watched_file(db: &DbPool, path: &Path) -> Option<i64> {
    if !is_watchable_archive(path) || !path.is_file() {
        return None;
    }
    let path_str = path.to_string_lossy().to_string();
    let path_norm = normalize_path(&path_str);
    let conn = db.conn().ok()?;

    // Skip if already present in library assets (assets table uses `status`, not `presence`).
    let existing_asset: Option<i64> = match conn
        .query_row(
            "SELECT id FROM assets WHERE path_norm = ?1 AND status <> 'trashed' LIMIT 1",
            [&path_norm],
            |r| r.get(0),
        )
        .optional()
    {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("watch_daemon dedup query failed for {path_norm}: {e}");
            return None;
        }
    };
    if existing_asset.is_some() {
        return None;
    }

    // Skip if any non-terminal import_file job (queued/resolving/running/etc.) for this path already exists.
    let mut stmt = conn
        .prepare("SELECT payload FROM jobs WHERE kind = 'import_file' AND state NOT IN ('done', 'failed', 'cancelled', 'abandoned')")
        .ok()?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .ok()?;
    for row in rows.flatten() {
        if let Ok(v) = serde_json::from_str::<Value>(&row) {
            if let Some(p) = v.get("path").and_then(|x| x.as_str()) {
                if normalize_path(p) == path_norm {
                    return None;
                }
            }
        }
    }

    let payload = json!({ "path": path_str, "source": "watch" }).to_string();
    conn.execute(
        "INSERT INTO jobs(kind, item_id, payload, state, attempts, priority, created_at) \
         VALUES ('import_file', NULL, ?1, 'queued', 0, 4, ?2)",
        params![payload, now_iso()],
    )
    .ok()?;
    let job_id = conn.last_insert_rowid();
    tracing::info!("watch: queued import_file job #{job_id} for {path_str}");
    Some(job_id)
}

fn sync_watchers(
    state: &AppState,
    watchers: &mut HashMap<String, (PathBuf, RecommendedWatcher)>,
    tx: &mpsc::UnboundedSender<(PathBuf, PathBuf)>,
) {
    let desired = parse_enabled_watch_paths(&state.db);
    let desired_keys: HashSet<String> = desired
        .iter()
        .map(|p| normalize_path(&p.to_string_lossy()))
        .collect();

    watchers.retain(|k, (dir, _)| {
        let keep = desired_keys.contains(k);
        if !keep {
            tracing::info!("watch: stopped watching {}", dir.display());
        }
        keep
    });

    for dir in desired {
        let key = normalize_path(&dir.to_string_lossy());
        if watchers.contains_key(&key) {
            continue;
        }
        let tx_clone = tx.clone();
        let root_clone = dir.clone();
        let watcher_res = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                let Ok(event) = res else { return };
                let interesting = matches!(
                    event.kind,
                    EventKind::Create(_)
                        | EventKind::Modify(ModifyKind::Data(_))
                        | EventKind::Modify(ModifyKind::Name(_))
                        | EventKind::Modify(ModifyKind::Any)
                );
                if !interesting {
                    return;
                }
                for path in event.paths {
                    if is_watchable_archive(&path) && within_max_depth(&root_clone, &path) {
                        let _ = tx_clone.send((root_clone.clone(), path));
                    }
                }
            },
            Config::default(),
        );
        match watcher_res {
            Ok(mut watcher) => match watcher.watch(&dir, RecursiveMode::Recursive) {
                Ok(()) => {
                    tracing::info!("watch: watching inbox {}", dir.display());
                    watchers.insert(key, (dir, watcher));
                }
                Err(e) => {
                    tracing::warn!("watch: failed to watch {}: {e}", dir.display());
                }
            },
            Err(e) => {
                tracing::warn!("watch: failed to create watcher for {}: {e}", dir.display());
            }
        }
    }

    if let Ok(mut active) = state.active_watches.lock() {
        let mut list: Vec<String> = watchers
            .values()
            .map(|(p, _)| p.to_string_lossy().to_string())
            .collect();
        list.sort();
        *active = list;
    }
}

pub fn spawn_watch_daemon(
    state: AppState,
    shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    spawn_watch_daemon_with_timing(state, shutdown_rx, DEFAULT_STABILITY, DEFAULT_POLL)
}

pub fn spawn_watch_daemon_with_timing(
    state: AppState,
    mut shutdown_rx: watch::Receiver<bool>,
    stability: Duration,
    poll: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::unbounded_channel::<(PathBuf, PathBuf)>();
        let mut watchers: HashMap<String, (PathBuf, RecommendedWatcher)> = HashMap::new();
        let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));

        sync_watchers(&state, &mut watchers, &tx);
        let mut resync_tick = tokio::time::interval(Duration::from_secs(30));
        resync_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = state.watch_reload.notified() => {
                    sync_watchers(&state, &mut watchers, &tx);
                }
                _ = resync_tick.tick() => {
                    sync_watchers(&state, &mut watchers, &tx);
                }
                maybe_ev = rx.recv() => {
                    let Some((_root, path)) = maybe_ev else { break };
                    let norm = normalize_path(&path.to_string_lossy());
                    let inserted = in_flight
                        .lock()
                        .map(|mut set| set.insert(norm.clone()))
                        .unwrap_or(false);
                    if !inserted {
                        continue;
                    }
                    let db = state.db.clone();
                    let in_flight_clone = in_flight.clone();
                    let mut child_shutdown = shutdown_rx.clone();
                    tokio::spawn(async move {
                        let ready = wait_for_stable_file(&path, stability, poll, &mut child_shutdown).await;
                        if ready {
                            let _ = enqueue_watched_file(&db, &path);
                        }
                        if let Ok(mut set) = in_flight_clone.lock() {
                            set.remove(&norm);
                        }
                    });
                }
            }
        }

        watchers.clear();
        if let Ok(mut active) = state.active_watches.lock() {
            active.clear();
        }
        tracing::info!("watch: daemon shut down cleanly");
    })
}
