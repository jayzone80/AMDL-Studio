//! Debounced filesystem watcher for instant AMDL hot-reload (<2ms recompile).
//! Watches the parent directory so atomic save/rename workflows (editors & AI agents)
//! always trigger reliably, with self-write suppression for studio-initiated saves.

use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum WatchSignal {
    ExternalEdit(PathBuf),
}

pub struct FileWatcher {
    _watcher: RecommendedWatcher,
    rx: Receiver<WatchSignal>,
    ignore_until: Arc<Mutex<Instant>>,
    last_emit: Instant,
}

impl FileWatcher {
    pub fn watch_file(
        target_path: &Path,
        repaint_ctx: Option<eframe::egui::Context>,
    ) -> Result<Self, String> {
        let canonical = target_path
            .canonicalize()
            .unwrap_or_else(|_| target_path.to_path_buf());
        let target_name = canonical
            .file_name()
            .map(|s| s.to_os_string())
            .ok_or_else(|| "Watched path has no filename".to_string())?;
        let watch_dir = canonical
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let (tx, rx) = mpsc::channel::<WatchSignal>();
        let ignore_until = Arc::new(Mutex::new(Instant::now()));
        let ignore_clone = Arc::clone(&ignore_until);
        let canonical_clone = canonical.clone();

        let mut watcher = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                let Ok(ev) = res else {
                    return;
                };
                match ev.kind {
                    EventKind::Modify(_) | EventKind::Create(_) => {}
                    _ => return,
                }
                let matches = ev.paths.iter().any(|p| {
                    p.file_name().map(|n| n == target_name).unwrap_or(false)
                });
                if !matches {
                    return;
                }
                if let Ok(until) = ignore_clone.lock() {
                    if Instant::now() < *until {
                        return;
                    }
                }
                let _ = tx.send(WatchSignal::ExternalEdit(canonical_clone.clone()));
                if let Some(ref ctx) = repaint_ctx {
                    ctx.request_repaint();
                }
            },
            Config::default().with_poll_interval(Duration::from_millis(80)),
        )
        .map_err(|e| format!("Failed to create watcher: {e}"))?;

        watcher
            .watch(&watch_dir, RecursiveMode::NonRecursive)
            .map_err(|e| format!("Failed to watch {}: {e}", watch_dir.display()))?;

        Ok(Self {
            _watcher: watcher,
            rx,
            ignore_until,
            last_emit: Instant::now() - Duration::from_secs(1),
        })
    }

    /// Suppress watcher notifications briefly while `amdl-studio` itself writes to the file.
    pub fn suppress_self_write(&self, duration: Duration) {
        if let Ok(mut until) = self.ignore_until.lock() {
            *until = Instant::now() + duration;
        }
    }

    /// Drain queued events with a short debounce (~50ms) so multi-event saves coalesce into one reload.
    pub fn poll_changed(&mut self) -> Option<PathBuf> {
        let mut latest = None;
        while let Ok(WatchSignal::ExternalEdit(p)) = self.rx.try_recv() {
            latest = Some(p);
        }
        if latest.is_some() && self.last_emit.elapsed() >= Duration::from_millis(50) {
            self.last_emit = Instant::now();
            return latest;
        }
        None
    }
}
