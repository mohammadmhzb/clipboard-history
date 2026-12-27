//! Background D-Bus worker.
//!
//! The UI thread never blocks on D-Bus: it sends [`Command`]s into a channel, and this worker runs
//! the calls on its own thread with its own event loop, pushing [`Update`]s back through a callback
//! that marshals them onto the Slint event loop.
//!
//! The worker also subscribes to the daemon's `Changed` signal, so the window refreshes when history
//! changes without polling. Connection loss is detected, reported to the UI and retried forever.

use std::sync::Arc;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use cbh_core::{Entry, Settings, Stats, UiSettings};
use futures_lite::StreamExt;
use zbus::proxy;

use crate::ipc;
use crate::messages;

pub const LIST_LIMIT: u32 = 500;
pub const SEARCH_LIMIT: u32 = 200;
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const SIGNAL_COALESCE: Duration = Duration::from_millis(80);

/// Typed view of the daemon interface. Rust names are snake_case and the D-Bus members are named
/// explicitly, so the names cannot drift with a macro convention.
#[proxy(
    interface = "org.clipboardhistory.Service",
    default_service = "org.clipboardhistory.Service",
    default_path = "/org/clipboardhistory/Service"
)]
pub trait Daemon {
    #[zbus(name = "Ping")]
    fn ping(&self) -> zbus::Result<String>;

    #[zbus(name = "List")]
    fn list(&self, limit: u32) -> zbus::Result<String>;

    #[zbus(name = "Search")]
    fn search(&self, query: &str, limit: u32) -> zbus::Result<String>;

    #[zbus(name = "Pin")]
    fn pin(&self, id: &str, pinned: bool) -> zbus::Result<bool>;

    #[zbus(name = "Delete")]
    fn delete(&self, id: &str) -> zbus::Result<bool>;

    #[zbus(name = "Clear")]
    fn clear(&self, keep_pinned: bool) -> zbus::Result<u32>;

    #[zbus(name = "GetEntry")]
    fn get_entry(&self, id: &str) -> zbus::Result<String>;

    #[zbus(name = "GetSettings")]
    fn get_settings(&self) -> zbus::Result<String>;

    #[zbus(name = "UpdateSettings")]
    fn update_settings(&self, settings: &str) -> zbus::Result<String>;

    #[zbus(name = "Status")]
    fn status(&self) -> zbus::Result<String>;

    #[zbus(name = "Stats")]
    fn stats(&self) -> zbus::Result<String>;

    #[zbus(name = "RequestCopy")]
    fn request_copy(&self, id: &str) -> zbus::Result<bool>;

    #[zbus(name = "GetUiSettings")]
    fn get_ui_settings(&self) -> zbus::Result<String>;

    #[zbus(name = "UpdateUiSettings")]
    fn update_ui_settings(&self, settings: &str) -> zbus::Result<String>;

    #[zbus(name = "GetShortcut")]
    fn get_shortcut(&self) -> zbus::Result<String>;

    #[zbus(name = "SetShortcut")]
    fn set_shortcut(&self, shortcut: &str) -> zbus::Result<String>;
}

#[derive(Debug, Clone)]
pub enum Command {
    Refresh,
    Search { seq: u64, query: String },
    Copy(String),
    SetPinned(String, bool),
    Delete(String),
    Clear,
    SaveLimits { max_entries: i64, retention_days: i64, max_chars: i64 },
    SetMonitoring(bool),
    SetPrivateMode(bool),
    SetDetectHints(bool),
    SaveExcluded(String),
    ApplyShortcut(String),
    SaveUi(UiSettings),
    Stop,
}

/// What the worker reports back to the UI thread.
#[derive(Debug, Clone)]
pub enum Update {
    Connection { online: bool, label: String },
    Snapshot { entries: Vec<Entry>, stats: Stats, settings: Settings, ui: UiSettings },
    SearchResults { seq: u64, entries: Vec<Entry> },
    Ui(UiSettings),
    Shortcut { current: String, default: String },
    ShortcutApplied(String),
    ShortcutError(String),
    Toast(String),
    Error(String),
}

enum Next {
    Command(Result<Command, async_channel::RecvError>),
    /// `None` means the signal stream ended, i.e. the connection is gone.
    Signal(Option<()>),
}

enum SessionEnd {
    Stopped,
    Disconnected(String),
}

enum CallError {
    /// The daemon answered with an error; the connection is healthy.
    Message(String),
    /// The connection itself failed; reconnect.
    Fatal(String),
}

type Push = Arc<dyn Fn(Update) + Send + Sync>;

/// Starts the worker and returns the channel the UI uses to send commands.
pub fn spawn(push: impl Fn(Update) + Send + Sync + 'static) -> Sender<Command> {
    let (commands, command_rx) = async_channel::bounded::<Command>(64);
    let push: Push = Arc::new(push);

    let thread_push = Arc::clone(&push);
    std::thread::Builder::new()
        .name("cbh-ui-dbus".to_string())
        .spawn(move || {
            futures_lite::future::block_on(async move {
                loop {
                    if command_rx.is_closed() {
                        return;
                    }
                    match run_session(&command_rx, &thread_push).await {
                        SessionEnd::Stopped => return,
                        SessionEnd::Disconnected(reason) => {
                            thread_push(Update::Connection {
                                online: false,
                                label: format!("Service unavailable — retrying ({reason})"),
                            });
                        }
                    }
                    async_io::Timer::after(RECONNECT_DELAY).await;
                }
            });
        })
        .expect("cannot start the D-Bus worker thread");

    commands
}

async fn run_session(command_rx: &Receiver<Command>, push: &Push) -> SessionEnd {
    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(err) => return SessionEnd::Disconnected(format!("no session bus: {err}")),
    };
    let proxy = match DaemonProxy::new(&connection).await {
        Ok(proxy) => proxy,
        Err(err) => return SessionEnd::Disconnected(err.to_string()),
    };
    if let Err(err) = proxy.ping().await {
        return SessionEnd::Disconnected(err.to_string());
    }

    push(Update::Connection {
        online: true,
        label: "Connected to the background service".to_string(),
    });

    let mut stream = match changed_stream(&connection).await {
        Ok(stream) => stream,
        Err(err) => return SessionEnd::Disconnected(format!("cannot watch for changes: {err}")),
    };

    if let Err(reason) = refresh(&proxy, push).await {
        return SessionEnd::Disconnected(reason);
    }
    push_shortcut(&proxy, push).await;

    let end = loop {
        // Whichever happens first: a command from the UI, or a signal from the daemon. Using a race
        // keeps both futures on this one loop instead of adding a forwarding task.
        let next = futures_lite::future::race(
            async { Next::Command(command_rx.recv().await) },
            async { Next::Signal(stream.next().await.map(|_| ())) },
        )
        .await;

        match next {
            Next::Command(Err(_)) => break SessionEnd::Stopped,
            Next::Command(Ok(Command::Stop)) => break SessionEnd::Stopped,
            Next::Signal(None) => {
                break SessionEnd::Disconnected("the connection to the service ended".to_string())
            }
            Next::Signal(Some(())) => {
                // Coalesce bursts (a clear emits one, a bulk import several).
                async_io::Timer::after(SIGNAL_COALESCE).await;
                if let Err(reason) = refresh(&proxy, push).await {
                    break SessionEnd::Disconnected(reason);
                }
            }
            Next::Command(Ok(command)) => match handle(&proxy, push, command).await {
                Ok(()) => {}
                Err(CallError::Message(text)) => push(Update::Error(text)),
                Err(CallError::Fatal(text)) => break SessionEnd::Disconnected(text),
            },
        }
    };

    end
}

async fn changed_stream(
    connection: &zbus::Connection,
) -> Result<zbus::MessageStream, String> {
    use zbus::message::Type;
    use zbus::MatchRule;

    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface(ipc::SERVICE_INTERFACE)
        .map_err(|err| err.to_string())?
        .member("Changed")
        .map_err(|err| err.to_string())?
        .path(ipc::SERVICE_PATH)
        .map_err(|err| err.to_string())?
        .build();
    zbus::MessageStream::for_match_rule(rule, connection, Some(64))
        .await
        .map_err(|err| err.to_string())
}

async fn refresh(proxy: &DaemonProxy<'_>, push: &Push) -> Result<(), String> {
    let list = proxy.list(LIST_LIMIT).await.map_err(|err| err.to_string())?;
    let stats = proxy.stats().await.map_err(|err| err.to_string())?;
    let settings = proxy.get_settings().await.map_err(|err| err.to_string())?;
    let ui = proxy.get_ui_settings().await.map_err(|err| err.to_string())?;

    let entries = ipc::parse_entries(&list);
    let Some(stats) = ipc::parse_stats(&stats) else {
        return Err("the service returned unreadable statistics".to_string());
    };
    let Some(settings) = ipc::parse_settings(&settings) else {
        return Err("the service returned unreadable settings".to_string());
    };
    let Some(ui) = ipc::parse_ui_settings(&ui) else {
        return Err("the service returned unreadable application settings".to_string());
    };

    push(Update::Snapshot { entries, stats, settings, ui });
    Ok(())
}

async fn push_shortcut(proxy: &DaemonProxy<'_>, push: &Push) {
    if let Ok(json) = proxy.get_shortcut().await {
        let current = ipc::parse_shortcut(&json).unwrap_or_default();
        let default = ipc::parse_shortcut_default(&json).unwrap_or_default();
        push(Update::Shortcut { current, default });
    }
}

/// Runs one D-Bus call and classifies failures: an unreachable service means reconnect, anything
/// else is a message the user can read.
async fn call<T>(
    proxy: &DaemonProxy<'_>,
    future: impl std::future::Future<Output = zbus::Result<T>>,
) -> Result<T, CallError> {
    match future.await {
        Ok(value) => Ok(value),
        Err(err) => {
            if proxy.ping().await.is_ok() {
                Err(CallError::Message(err.to_string()))
            } else {
                Err(CallError::Fatal(err.to_string()))
            }
        }
    }
}

async fn current_settings(proxy: &DaemonProxy<'_>) -> Result<Settings, CallError> {
    let json = call(proxy, proxy.get_settings()).await?;
    ipc::parse_settings(&json)
        .ok_or_else(|| CallError::Message("the service returned unreadable settings".to_string()))
}

async fn save_settings(
    proxy: &DaemonProxy<'_>,
    push: &Push,
    change: impl FnOnce(&mut Settings),
) -> Result<(), CallError> {
    let mut settings = current_settings(proxy).await?;
    change(&mut settings);
    call(proxy, proxy.update_settings(&ipc::settings_json(&settings))).await?;
    refresh(proxy, push).await.map_err(CallError::Fatal)
}

async fn handle(proxy: &DaemonProxy<'_>, push: &Push, command: Command) -> Result<(), CallError> {
    match command {
        Command::Stop => Ok(()),
        Command::Refresh => refresh(proxy, push).await.map_err(CallError::Fatal),
        Command::Search { seq, query } => {
            let json = call(proxy, proxy.search(&query, SEARCH_LIMIT)).await?;
            push(Update::SearchResults { seq, entries: ipc::parse_entries(&json) });
            Ok(())
        }
        Command::Copy(id) => {
            let accepted = call(proxy, proxy.request_copy(&id)).await?;
            if accepted {
                push(Update::Toast(messages::COPY_REQUESTED.to_string()));
            } else {
                push(Update::Error(messages::ENTRY_GONE.to_string()));
            }
            Ok(())
        }
        Command::SetPinned(id, pinned) => {
            call(proxy, proxy.pin(&id, pinned)).await?;
            refresh(proxy, push).await.map_err(CallError::Fatal)
        }
        Command::Delete(id) => {
            call(proxy, proxy.delete(&id)).await?;
            refresh(proxy, push).await.map_err(CallError::Fatal)
        }
        Command::Clear => {
            call(proxy, proxy.clear(true)).await?;
            refresh(proxy, push).await.map_err(CallError::Fatal)
        }
        Command::SaveLimits { max_entries, retention_days, max_chars } => {
            save_settings(proxy, push, |settings| {
                settings.limits.max_entries = max_entries;
                settings.limits.retention_days = retention_days;
                settings.limits.max_chars = max_chars;
            })
            .await
        }
        Command::SetMonitoring(enabled) => {
            save_settings(proxy, push, |settings| settings.monitoring_enabled = enabled).await
        }
        Command::SetPrivateMode(enabled) => {
            save_settings(proxy, push, |settings| settings.private_mode = enabled).await
        }
        Command::SetDetectHints(enabled) => {
            save_settings(proxy, push, |settings| settings.detect_password_hints = enabled).await
        }
        Command::SaveExcluded(text) => {
            let apps = ipc::text_to_excluded(&text);
            save_settings(proxy, push, |settings| settings.excluded_apps = apps).await
        }
        Command::ApplyShortcut(shortcut) => {
            match call(proxy, proxy.set_shortcut(&shortcut)).await {
                Ok(json) => {
                    let applied = ipc::parse_shortcut(&json).unwrap_or(shortcut);
                    push(Update::ShortcutApplied(applied));
                    Ok(())
                }
                Err(CallError::Message(text)) => {
                    push(Update::ShortcutError(text));
                    Ok(())
                }
                Err(fatal) => Err(fatal),
            }
        }
        Command::SaveUi(ui) => {
            let json = call(proxy, proxy.update_ui_settings(&ipc::ui_settings_json(&ui))).await?;
            if let Some(applied) = ipc::parse_ui_settings(&json) {
                push(Update::Ui(applied));
            }
            Ok(())
        }
    }
}
