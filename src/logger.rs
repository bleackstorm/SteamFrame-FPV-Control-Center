use chrono::Local;
use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::thread;

const MAX_LOG_ENTRIES: usize = 1000;
/// Taille maximale du fichier journal avant rotation vers `<fichier>.old` (5 Mo).
const MAX_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFilter {
    All,
    WarningsAndErrors,
    ErrorsOnly,
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: Level,
    pub target: String,
    pub message: String,
}

pub struct LogBuffer {
    pub entries: VecDeque<LogEntry>,
    pub error_count: usize,
    pub warn_count: usize,
    pub revision: Arc<AtomicU64>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            error_count: 0,
            warn_count: 0,
            revision: Arc::new(AtomicU64::new(0)),
        }
    }
}

enum FileLogCmd {
    Line { text: String, flush: bool },
    Flush,
    FlushSync(mpsc::SyncSender<()>),
}

static GLOBAL_LOG_TX: std::sync::OnceLock<SyncSender<FileLogCmd>> = std::sync::OnceLock::new();

/// Logger centralisé capturant tous les événements et erreurs pour l'interface graphique
/// et les enregistrant sur un thread I/O dédié (stderr + fichier) sans jamais bloquer les boucles temps réel.
pub struct GuiLogger {
    buffer: Arc<Mutex<LogBuffer>>,
    file_tx: Option<SyncSender<FileLogCmd>>,
}

/// Ouvre le fichier journal en appliquant une rotation vers `<chemin>.old` si sa taille atteint `max_bytes`.
fn open_rotated_log_file(path: &str, max_bytes: u64) -> Option<(BufWriter<File>, u64)> {
    let p = Path::new(path);
    let mut current_size = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if current_size >= max_bytes {
        let backup = format!("{}.old", path);
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(p, &backup);
        current_size = 0;
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .ok()?;
    Some((BufWriter::new(file), current_size))
}

impl GuiLogger {
    pub fn init(log_file_path: &str) -> Arc<Mutex<LogBuffer>> {
        let buffer = Arc::new(Mutex::new(LogBuffer::default()));
        let log_path_owned = log_file_path.to_string();
        let initial_writer = open_rotated_log_file(&log_path_owned, MAX_LOG_FILE_BYTES);

        let (tx, rx) = mpsc::sync_channel::<FileLogCmd>(512);
        let file_tx = thread::Builder::new()
            .name("fpv-log-writer".into())
            .spawn(move || {
                let mut writer_state = initial_writer;
                let mut stderr = std::io::stderr();
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        FileLogCmd::Line { text, flush } => {
                            let bytes = text.as_bytes();
                            let _ = stderr.write_all(bytes);
                            if let Some((ref mut w, ref mut written_bytes)) = writer_state {
                                if w.write_all(bytes).is_ok() {
                                    *written_bytes = written_bytes.saturating_add(bytes.len() as u64);
                                }
                                if flush {
                                    let _ = w.flush();
                                }
                                if *written_bytes >= MAX_LOG_FILE_BYTES {
                                    let _ = w.flush();
                                    writer_state =
                                        open_rotated_log_file(&log_path_owned, MAX_LOG_FILE_BYTES);
                                }
                            }
                        }
                        FileLogCmd::Flush => {
                            let _ = stderr.flush();
                            if let Some((ref mut w, _)) = writer_state {
                                let _ = w.flush();
                            }
                        }
                        FileLogCmd::FlushSync(ack) => {
                            let _ = stderr.flush();
                            if let Some((ref mut w, _)) = writer_state {
                                let _ = w.flush();
                            }
                            let _ = ack.send(());
                        }
                    }
                }
                let _ = stderr.flush();
                if let Some((ref mut w, _)) = writer_state {
                    let _ = w.flush();
                }
            })
            .ok()
            .map(|_| {
                let _ = GLOBAL_LOG_TX.set(tx.clone());
                tx
            });

        let logger = Box::new(Self {
            buffer: Arc::clone(&buffer),
            file_tx,
        });

        if log::set_boxed_logger(logger).is_ok() {
            log::set_max_level(LevelFilter::Info);
        }

        buffer
    }

    /// Attend la vidange complète du fichier journal et de `stderr` avant la fin du processus.
    pub fn flush_blocking() {
        if let Some(tx) = GLOBAL_LOG_TX.get() {
            let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(1);
            if tx.send(FileLogCmd::FlushSync(ack_tx)).is_ok() {
                let _ = ack_rx.recv_timeout(std::time::Duration::from_millis(500));
            }
        }
    }
}

impl Log for GuiLogger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        let t = metadata.target();
        if t.starts_with("blade_graphics")
            || t.starts_with("naga")
            || t.starts_with("zbus")
            || t.starts_with("tracing")
            || t.starts_with("calloop")
            || t.starts_with("winit")
        {
            return metadata.level() <= Level::Warn;
        }
        metadata.level() <= Level::Info
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }

        let now = Local::now().format("%H:%M:%S%.3f").to_string();
        let entry = LogEntry {
            timestamp: now,
            level: record.level(),
            target: record.target().to_string(),
            message: format!("{}", record.args()),
        };

        // Envoi non-bloquant vers le thread I/O dédié (stderr + fichier, jamais de syscall bloquant ici)
        if let Some(ref tx) = self.file_tx {
            let line = format!(
                "[{}] [{:<5}] ({}) {}\n",
                entry.timestamp, entry.level, entry.target, entry.message
            );
            let _ = tx.try_send(FileLogCmd::Line {
                text: line,
                flush: record.level() <= Level::Warn,
            });
        }

        // Ajout dans le tampon de l'interface graphique
        let mut lock = self.buffer.lock();
        if record.level() == Level::Error {
            lock.error_count += 1;
        } else if record.level() == Level::Warn {
            lock.warn_count += 1;
        }

        if lock.entries.len() >= MAX_LOG_ENTRIES {
            if let Some(old) = lock.entries.pop_front() {
                match old.level {
                    Level::Error => lock.error_count = lock.error_count.saturating_sub(1),
                    Level::Warn => lock.warn_count = lock.warn_count.saturating_sub(1),
                    _ => {}
                }
            }
        }
        lock.entries.push_back(entry);
        lock.revision.fetch_add(1, Ordering::Release);
    }

    fn flush(&self) {
        if let Some(ref tx) = self.file_tx {
            let _ = tx.try_send(FileLogCmd::Flush);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_rotation_moves_oversized_file_to_old() {
        let dir = std::env::temp_dir().join(format!(
            "steamframe_log_rot_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let log_path = dir.join("test.log");
        let backup_path = dir.join("test.log.old");
        let _ = fs::remove_file(&log_path);
        let _ = fs::remove_file(&backup_path);

        let path_str = log_path.to_str().unwrap();
        // Écrire 200 octets initiaux
        {
            let (mut w, sz) = open_rotated_log_file(path_str, 100).unwrap();
            assert_eq!(sz, 0);
            w.write_all(&[b'A'; 200]).unwrap();
            w.flush().unwrap();
        }
        // La réouverture avec seuil 100 doit tourner test.log -> test.log.old
        {
            let (mut w, sz) = open_rotated_log_file(path_str, 100).unwrap();
            assert_eq!(sz, 0);
            w.write_all(b"fresh\n").unwrap();
            w.flush().unwrap();
        }

        assert_eq!(fs::metadata(&backup_path).unwrap().len(), 200);
        assert_eq!(fs::read_to_string(&log_path).unwrap(), "fresh\n");

        let _ = fs::remove_file(&log_path);
        let _ = fs::remove_file(&backup_path);
        let _ = fs::remove_dir(&dir);
    }
}
