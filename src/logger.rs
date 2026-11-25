use chrono::Local;
use log::{Level, LevelFilter, Log, Metadata, Record};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::Arc;
use std::thread;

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

enum FileLogCmd {
    Line { text: String, flush: bool },
    Flush,
}

/// Logger centralisé capturant tous les événements et erreurs pour l'interface graphique
/// et les enregistrant sur un thread I/O dédié sans jamais bloquer les boucles temps réel.
pub struct GuiLogger {
    buffer: Arc<Mutex<LogBuffer>>,
    file_tx: Option<SyncSender<FileLogCmd>>,
}

impl GuiLogger {
    pub fn init(log_file_path: &str) -> Arc<Mutex<LogBuffer>> {
        let buffer = Arc::new(Mutex::new(LogBuffer::default()));

        let file_tx = OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_file_path)
            .ok()
            .and_then(|file| {
                let (tx, rx) = mpsc::sync_channel::<FileLogCmd>(512);
                thread::Builder::new()
                    .name("fpv-log-writer".into())
                    .spawn(move || {
                        let mut writer = BufWriter::new(file);
                        while let Ok(cmd) = rx.recv() {
                            match cmd {
                                FileLogCmd::Line { text, flush } => {
                                    let _ = writer.write_all(text.as_bytes());
                                    if flush {
                                        let _ = writer.flush();
                                    }
                                }
                                FileLogCmd::Flush => {
                                    let _ = writer.flush();
                                }
                            }
                        }
                        let _ = writer.flush();
                    })
                    .ok()
                    .map(|_| tx)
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

        // Envoi non-bloquant vers le thread d'écriture disque (jamais d'I/O sur thread temps réel)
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
