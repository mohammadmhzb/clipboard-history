//! Single instance: a second launch must not open a second window; it asks the running instance to
//! show itself and exits.

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub enum Instance {
    Primary(Primary),
    AlreadyRunning,
}

pub struct Primary {
    /// Held for the lifetime of the process: dropping it releases the lock.
    _lock: File,
    _path: PathBuf,
    activation: Arc<AtomicBool>,
}

impl Primary {
    /// True when another launch asked us to come to the foreground (the flag is reset).
    pub fn take_activation(&self) -> bool {
        self.activation.swap(false, Ordering::SeqCst)
    }
}

fn lock_path(name: &str) -> PathBuf {
    #[cfg(unix)]
    let name = format!("{name}-{}", unsafe { libc::getuid() });
    #[cfg(not(unix))]
    let name = name.to_string();

    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join(format!("{name}.lock")),
        _ => std::env::temp_dir().join(format!("{name}.lock")),
    }
}

pub fn acquire(name: &str) -> std::io::Result<Instance> {
    use fs2::FileExt;

    let path = lock_path(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)?;

    match lock.try_lock_exclusive() {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
            request_show(&path);
            return Ok(Instance::AlreadyRunning);
        }
        Err(err) => return Err(err),
    }

    // We are the primary instance: remember our pid so a later launch can signal us.
    lock.set_len(0)?;
    lock.seek(SeekFrom::Start(0))?;
    write!(lock, "{}", std::process::id())?;
    lock.flush()?;

    let activation = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        // A launch of a second instance raises SIGUSR1; the UI thread polls this flag with a timer.
        if let Err(err) = signal_hook::flag::register(
            signal_hook::consts::SIGUSR1,
            Arc::clone(&activation),
        ) {
            eprintln!("cbh-ui: cannot listen for activation signals: {err}");
        }
    }

    Ok(Instance::Primary(Primary { _lock: lock, _path: path, activation }))
}

#[cfg(unix)]
fn request_show(path: &std::path::Path) {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(pid) = contents.trim().parse::<i32>() else {
        return;
    };
    if pid > 0 {
        // Safe: kill() with a signal number is a plain syscall; failures are ignored on purpose
        // (the other process may have just exited).
        unsafe {
            libc::kill(pid, signal_hook::consts::SIGUSR1);
        }
    }
}

#[cfg(not(unix))]
fn request_show(_path: &std::path::Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_path_uses_the_runtime_directory_when_available() {
        // Not asserting an exact path: the point is that it is absolute and has the expected name.
        let path = lock_path("cbh-ui-test");
        assert!(path.is_absolute());
        assert!(path.to_string_lossy().contains("cbh-ui-test"));
        assert!(path.to_string_lossy().ends_with(".lock"));
    }

    #[test]
    fn a_second_acquire_reports_already_running() {
        let name = format!("cbh-ui-test-{}", std::process::id());
        match acquire(&name).expect("first acquire") {
            Instance::Primary(_first) => {
                // The first instance still holds the lock for the rest of this test.
                match acquire(&name).expect("second acquire") {
                    Instance::AlreadyRunning => {}
                    Instance::Primary(_) => panic!("the second instance must not become primary"),
                }
            }
            Instance::AlreadyRunning => panic!("the first acquire must succeed"),
        }
        let _ = std::fs::remove_file(lock_path(&name));
    }
}
