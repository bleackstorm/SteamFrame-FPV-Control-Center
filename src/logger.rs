use chrono::Local;
use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAX_LOG_ENTRIES: usize = 1000;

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

/// Logger centralisé capturant tous les événements et erreurs pour l'interface graphique
/// et les enregistrant simultanément dans un fichier persistant sans réouverture synchrone.
pub struct GuiLogger {
    buffer: Arc<Mutex<LogBuffer>>,
    file_writer: Mutex<Option<BufWriter<File>>>,
}

impl GuiLogger {
    pub fn init(log_file_path: &str) -> Arc<Mutex<LogBuffer>> {
        let buffer = Arc::new(Mutex::new(LogBuffer::default()));

        let file_writer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_file_path)
            .ok()
            .map(BufWriter::new);

        let logger = Box::new(Self {
            buffer: Arc::clone(&buffer),
            file_writer: Mutex::new(file_writer),
        });

        if log::set_boxed_logger(logger).is_ok() {
            log::set_max_level(LevelFilter::Info);
        }

        buffer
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

        // Affichage console standard
        eprintln!(
            "[{}] [{:<5}] ({}) {}",
            entry.timestamp, entry.level, entry.target, entry.message
        );

        // Écriture persistante sur descripteur ouvert avec tampon BufWriter
        {
            let mut writer_lock = self.file_writer.lock();
            if let Some(ref mut writer) = *writer_lock {
                let _ = writeln!(
                    writer,
                    "[{}] [{:<5}] ({}) {}",
                    entry.timestamp, entry.level, entry.target, entry.message
                );
                if record.level() <= Level::Warn {
                    let _ = writer.flush();
                }
            }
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
        let mut writer_lock = self.file_writer.lock();
        if let Some(ref mut writer) = *writer_lock {
            let _ = writer.flush();
        }
    }
}
