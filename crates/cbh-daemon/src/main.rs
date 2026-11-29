//! Clipboard History daemon: owns the SQLite history and exposes it over the session bus.
//!
//! Startup is designed to be invisible: the extension (or any client) calls a method, the bus
//! activates the service through `org.clipboardhistory.Service.service`, and systemd keeps it
//! alive. If it is already running, a second instance exits immediately instead of fighting over
//! the database.
//!
//! Shutdown is deliberate: SIGTERM/SIGINT set a flag, the loop exits, the WAL is checkpointed and
//! the connection is dropped. A hard kill is still safe because SQLite's WAL is durable.

mod legacy_settings;
mod paths;
mod service;
mod shortcut;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cbh_core::{migration, Store};
use service::{Service, SERVICE_NAME, SERVICE_PATH};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> std::process::ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("cbh-daemon: fatal: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Default)]
struct Options {
    db: PathBuf,
    legacy_json: PathBuf,
    status: bool,
    migrate: bool,
    help: bool,
    version: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        db: env_path("CBH_DB_PATH").unwrap_or_else(paths::default_db_path),
        legacy_json: env_path("CBH_LEGACY_JSON").unwrap_or_else(paths::default_legacy_json_path),
        ..Default::default()
    };

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => {
                options.db = PathBuf::from(args.next().ok_or("--db needs a path")?);
            }
            "--legacy-json" => {
                options.legacy_json = PathBuf::from(args.next().ok_or("--legacy-json needs a path")?);
            }
            "--status" => options.status = true,
            "--migrate" => options.migrate = true,
            "--help" | "-h" => options.help = true,
            "--version" | "-V" => options.version = true,
            other if other.starts_with("--db=") => {
                options.db = PathBuf::from(&other["--db=".len()..]);
            }
            other if other.starts_with("--legacy-json=") => {
                options.legacy_json = PathBuf::from(&other["--legacy-json=".len()..]);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(options)
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

fn run() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let options = parse_args().map_err(|message| std::io::Error::other(format!("{message}\n\n{HELP}")))?;

    if options.help {
        print!("{HELP}");
        return Ok(std::process::ExitCode::SUCCESS);
    }
    if options.version {
        println!("cbh-daemon {VERSION}");
        return Ok(std::process::ExitCode::SUCCESS);
    }

    // `--status` runs *before* the store is opened: it uses a read-only, immutable snapshot and can
    // therefore never create, initialize, migrate or quarantine the database. It also does not take
    // the single-instance lock, so it works while the service is running.
    if options.status {
        println!("{}", service::read_only_status(&options.db, VERSION));
        return Ok(std::process::ExitCode::SUCCESS);
    }

    let (store, report) = Store::open(&options.db)?;
    if let Some(backup) = &report.quarantined {
        eprintln!(
            "cbh-daemon: the history database was damaged. It was moved to {} and a new one was \
             created; no data was deleted.",
            backup.display()
        );
    }
    if let Some(note) = &report.note {
        eprintln!("cbh-daemon: storage note: {note}");
    }

    let mut store = store;
    if options.migrate {
        let report = migration::migrate(&mut store, &options.legacy_json)?;
        println!("{}", report.summary());
        return Ok(std::process::ExitCode::SUCCESS);
    }

    // Only the serving instance holds the lock, so `--status` also works while the service runs.
    let _lock = match acquire_lock(&paths::runtime_lock_path()) {
        Ok(file) => Some(file),
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            eprintln!("cbh-daemon: another instance is already running; nothing to do");
            return Ok(std::process::ExitCode::SUCCESS);
        }
        Err(err) => return Err(err.into()),
    };

    match migration::migrate(&mut store, &options.legacy_json) {
        Ok(report) => eprintln!("cbh-daemon: migration: {}", report.summary()),
        Err(err) => eprintln!(
            "cbh-daemon: migration failed ({err}); the legacy file is untouched and history keeps \
             working from the database"
        ),
    }

    #[cfg(unix)]
    if let Some(note) = legacy_settings::import_settings(&mut store) {
        eprintln!("cbh-daemon: settings: {note}");
    }

    let started_at_ms = cbh_core::ids::now_ms();
    let store = Arc::new(Mutex::new(store));
    let shutdown = install_signal_flags();

    let connection = futures_lite::future::block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|err| std::io::Error::other(format!("cannot connect to the session bus: {err}")))?;
        let service =
            Service::new(Arc::clone(&store), VERSION, started_at_ms, connection.clone());
        connection
            .object_server()
            .at(SERVICE_PATH, service)
            .await
            .map_err(|err| std::io::Error::other(format!("cannot export {SERVICE_PATH}: {err}")))?;
        connection
            .request_name(SERVICE_NAME)
            .await
            .map_err(|err| std::io::Error::other(format!("cannot own {SERVICE_NAME}: {err}")))?;

        eprintln!(
            "cbh-daemon {VERSION}: serving {SERVICE_NAME} ({SERVICE_PATH}) from {}",
            options.db.display()
        );

        // Stay inside the async context so the connection's own tasks keep being driven; a blocking
        // sleep on the main thread here would stop the service from answering.
        while !shutdown.load(Ordering::Relaxed) {
            async_io::Timer::after(Duration::from_millis(200)).await;
        }
        Ok::<_, std::io::Error>(connection)
    })?;

    eprintln!("cbh-daemon: shutting down, flushing pending writes");
    let guard = store.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Err(err) = guard.flush() {
        eprintln!("cbh-daemon: could not checkpoint the database: {err}");
    }
    drop(guard);
    drop(connection);
    eprintln!("cbh-daemon: stopped");
    Ok(std::process::ExitCode::SUCCESS)
}

fn install_signal_flags() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        use signal_hook::consts::{SIGINT, SIGTERM};
        for signal in [SIGINT, SIGTERM] {
            if let Err(err) = signal_hook::flag::register(signal, Arc::clone(&flag)) {
                eprintln!("cbh-daemon: cannot listen for signal {signal}: {err}");
            }
        }
    }
    flag
}

fn acquire_lock(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use fs2::FileExt;

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new().create(true).read(true).write(true).open(path)?;
    file.try_lock_exclusive()?;
    Ok(file)
}

const HELP: &str = "\
cbh-daemon - Clipboard History background service

USAGE:
    cbh-daemon [OPTIONS]

OPTIONS:
    --db <PATH>             SQLite database (default: $XDG_DATA_HOME/clipboard-history-manager@local/history.sqlite3)
    --legacy-json <PATH>    Legacy history.json to import once (default: next to the database)
    --status                Describe the database as JSON and exit. Read-only: never creates,
                            initializes, repairs, migrates or quarantines anything.
    --migrate               Import the legacy history.json once and exit. The JSON file itself is
                            only read; the SQLite database is created if it does not exist yet.
    -h, --help              Show this help
    -V, --version           Show the version

ENVIRONMENT:
    CBH_DB_PATH             Same as --db
    CBH_LEGACY_JSON         Same as --legacy-json

The daemon registers org.clipboardhistory.Service on the session bus. Start it through systemd
(clipboard-history.service) or let D-Bus activation start it on first use.
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_path_ignores_empty_values() {
        std::env::set_var("CBH_TEST_EMPTY", "");
        assert_eq!(env_path("CBH_TEST_EMPTY"), None);
        std::env::set_var("CBH_TEST_SET", "/tmp/x");
        assert_eq!(env_path("CBH_TEST_SET"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(env_path("CBH_TEST_MISSING"), None);
    }
}
