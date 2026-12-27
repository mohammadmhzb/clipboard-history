//! Clipboard History desktop application.
//!
//! This binary is only a view: it talks to the existing `cbh-daemon` over D-Bus and never opens the
//! database, never monitors the clipboard and never duplicates business logic. The GNOME extension
//! keeps owning clipboard capture and the Super+V popup.

mod autostart;
mod dbus;
mod ipc;
mod messages;
mod model;
mod probe;
mod single_instance;
mod theme;

slint::include_modules!();

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use async_channel::Sender;
use cbh_core::{Entry, ThemePreference, UiSettings};
use dbus::{Command, Update};
use slint::{Model, ModelRc, SharedString, VecModel};

/// Stable application identifier used for the single-instance lock and the desktop entry.
const APP_ID: &str = "cbh-ui";
const RECENT_ON_DASHBOARD: usize = 5;

#[derive(Clone)]
struct Ui {
    window: slint::Weak<AppWindow>,
    commands: Sender<Command>,
    search_seq: Arc<AtomicU64>,
}

impl Ui {
    fn send(&self, command: Command) {
        if let Err(err) = self.commands.try_send(command) {
            eprintln!("cbh-ui: cannot reach the service worker: {err}");
        }
    }

    fn window(&self) -> Option<AppWindow> {
        self.window.upgrade()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{HELP}");
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("cbh-ui {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--probe") {
        return probe::run().map_err(|err| std::io::Error::other(err).into());
    }

    let start_hidden = args.iter().any(|arg| arg == "--hidden");

    let primary = match single_instance::acquire(APP_ID)? {
        single_instance::Instance::AlreadyRunning => {
            // The running instance was asked to show itself; nothing else to do.
            return Ok(());
        }
        single_instance::Instance::Primary(primary) => Arc::new(primary),
    };

    let window = AppWindow::new()?;
    let system_dark = theme::system_prefers_dark();
    window.set_dark(theme::is_dark(ThemePreference::System, system_dark));
    window.set_connection_label(SharedString::from("Connecting…"));
    window.set_launch_at_login(autostart::is_enabled());

    let search_seq = Arc::new(AtomicU64::new(0));
    // Filled right after `spawn`: the update bridge needs the command channel it returns.
    let sender_slot: Arc<OnceLock<Sender<Command>>> = Arc::new(OnceLock::new());
    let commands = dbus::spawn({
        let weak = window.as_weak();
        let search_seq = Arc::clone(&search_seq);
        let slot = Arc::clone(&sender_slot);
        move |update| {
            let is_snapshot = matches!(&update, Update::Snapshot { .. });
            let weak = weak.clone();
            let search_seq = Arc::clone(&search_seq);
            let slot = Arc::clone(&slot);
            if let Err(err) = slint::invoke_from_event_loop(move || {
                let Some(window) = weak.upgrade() else { return };
                apply(&window, update, system_dark, &search_seq);

                // A background refresh must not wipe an active search, so re-run it instead.
                if is_snapshot {
                    let query = window.get_query().to_string();
                    if !query.is_empty() {
                        if let Some(sender) = slot.get() {
                            let seq = search_seq.fetch_add(1, Ordering::SeqCst) + 1;
                            window.set_searching(true);
                            let _ = sender.try_send(Command::Search { seq, query });
                        }
                    }
                }
            }) {
                eprintln!("cbh-ui: cannot marshal an update onto the UI thread: {err}");
            }
        }
    });
    let _ = sender_slot.set(commands.clone());

    let ui = Ui {
        window: window.as_weak(),
        commands: commands.clone(),
        search_seq: Arc::clone(&search_seq),
    };
    wire(&window, &ui, system_dark);

    // A second launch raises SIGUSR1; this timer brings the window back.
    let activation_timer = slint::Timer::default();
    {
        let ui = ui.clone();
        let primary = Arc::clone(&primary);
        activation_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(250),
            move || {
                if primary.take_activation() {
                    if let Some(window) = ui.window() {
                        let _ = window.show();
                    }
                }
            },
        );
    }

    if !start_hidden {
        window.show()?;
    }
    slint::run_event_loop()?;

    let _ = commands.try_send(Command::Stop);
    drop(activation_timer);
    drop(primary);
    Ok(())
}

fn wire(window: &AppWindow, ui: &Ui, system_dark: bool) {
    {
        let ui = ui.clone();
        window.on_navigate(move |page| {
            if let Some(window) = ui.window() {
                window.set_page(page);
            }
        });
    }

    {
        let ui = ui.clone();
        window.on_search(move |query| {
            let seq = ui.search_seq.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(window) = ui.window() {
                window.set_searching(true);
            }
            ui.send(Command::Search { seq, query: query.to_string() });
        });
    }

    {
        let ui = ui.clone();
        window.on_copy_entry(move |id| ui.send(Command::Copy(id.to_string())));
    }
    {
        let ui = ui.clone();
        window.on_toggle_pin(move |id, pinned| {
            ui.send(Command::SetPinned(id.to_string(), pinned))
        });
    }
    {
        let ui = ui.clone();
        window.on_delete_entry(move |id| ui.send(Command::Delete(id.to_string())));
    }

    {
        let ui = ui.clone();
        window.on_ask_clear(move || {
            if let Some(window) = ui.window() {
                window.set_confirm_clear(true);
            }
        });
    }
    {
        let ui = ui.clone();
        window.on_cancel_clear(move || {
            if let Some(window) = ui.window() {
                window.set_confirm_clear(false);
            }
        });
    }
    {
        let ui = ui.clone();
        window.on_clear_history(move || {
            if let Some(window) = ui.window() {
                window.set_confirm_clear(false);
            }
            ui.send(Command::Clear);
        });
    }

    {
        let ui = ui.clone();
        window.on_save_limits(move |max_entries: i32, retention_days: i32, max_chars: i32| {
            ui.send(Command::SaveLimits {
                max_entries: max_entries as i64,
                retention_days: retention_days as i64,
                max_chars: max_chars as i64,
            });
        });
    }
    {
        let ui = ui.clone();
        window.on_set_monitoring(move |enabled| ui.send(Command::SetMonitoring(enabled)));
    }
    {
        let ui = ui.clone();
        window.on_set_private_mode(move |enabled| ui.send(Command::SetPrivateMode(enabled)));
    }
    {
        let ui = ui.clone();
        window.on_set_hints(move |enabled| ui.send(Command::SetDetectHints(enabled)));
    }
    {
        let ui = ui.clone();
        window.on_save_excluded(move |text| ui.send(Command::SaveExcluded(text.to_string())));
    }

    {
        let ui = ui.clone();
        window.on_apply_shortcut(move |shortcut| {
            if let Some(window) = ui.window() {
                window.set_shortcut_error(SharedString::from(""));
            }
            ui.send(Command::ApplyShortcut(shortcut.to_string()));
        });
    }

    {
        let ui = ui.clone();
        window.on_set_theme(move |index| {
            if let Some(window) = ui.window() {
                window.set_theme_pref(index);
                window.set_dark(theme::is_dark(index_to_theme(index), system_dark));
                save_ui(&ui);
            }
        });
    }
    {
        let ui = ui.clone();
        window.on_set_theme(move |index| {
            if let Some(window) = ui.window() {
                window.set_theme_pref(index);
                window.set_dark(theme::is_dark(index_to_theme(index), system_dark));
                save_ui(&ui);
            }
        });
    }
    {
        let ui = ui.clone();
        window.on_set_start_hidden(move |hidden| {
            if let Some(window) = ui.window() {
                window.set_start_hidden(hidden);
                save_ui(&ui);
            }
        });
    }
    {
        let ui = ui.clone();
        window.on_set_launch_at_login(move |enabled| {
            let Some(window) = ui.window() else { return };
            window.set_launch_at_login(enabled);
            match autostart::set_enabled(enabled) {
                Ok(()) => save_ui(&ui),
                Err(err) => {
                    window.set_launch_at_login(!enabled);
                    window.set_banner(SharedString::from(format!(
                        "{}{}",
                        messages::AUTOSTART_FAILED,
                        err
                    )));
                    window.set_banner_error(true);
                }
            }
        });
    }

    {
        let ui = ui.clone();
        window.on_refresh(move || ui.send(Command::Refresh));
    }
    {
        let ui = ui.clone();
        window.on_dismiss_banner(move || {
            if let Some(window) = ui.window() {
                window.set_banner(SharedString::from(""));
                window.set_banner_error(false);
            }
        });
    }

    {
        let ui = ui.clone();
        window.on_move_selection(move |delta| {
            let Some(window) = ui.window() else { return };
            let length = window.get_entries().row_count() as i32;
            if length == 0 {
                return;
            }
            let next = (window.get_selected() + delta).clamp(0, length - 1);
            window.set_selected(next);
        });
    }
    {
        let ui = ui.clone();
        window.on_activate_selected(move |action| {
            let Some(window) = ui.window() else { return };
            let entries = window.get_entries();
            let index = window.get_selected().max(0) as usize;
            let Some(entry) = entries.row_data(index) else { return };
            match action {
                0 => ui.send(Command::Copy(entry.id.to_string())),
                1 => ui.send(Command::SetPinned(entry.id.to_string(), !entry.pinned)),
                _ => ui.send(Command::Delete(entry.id.to_string())),
            }
        });
    }

    {
        let ui = ui.clone();
        window.on_hide_window(move || {
            if let Some(window) = ui.window() {
                let _ = window.hide();
            }
        });
    }
}

fn save_ui(ui: &Ui) {
    if let Some(window) = ui.window() {
        ui.send(Command::SaveUi(current_ui(&window)));
    }
}

fn current_ui(window: &AppWindow) -> UiSettings {
    UiSettings {
        theme: index_to_theme(window.get_theme_pref()),
        start_hidden: window.get_start_hidden(),
        launch_at_login: window.get_launch_at_login(),
    }
}

fn theme_to_index(theme: ThemePreference) -> i32 {
    match theme {
        ThemePreference::System => 0,
        ThemePreference::Light => 1,
        ThemePreference::Dark => 2,
    }
}

fn index_to_theme(index: i32) -> ThemePreference {
    match index {
        1 => ThemePreference::Light,
        2 => ThemePreference::Dark,
        _ => ThemePreference::System,
    }
}

fn entry_item(entry: &Entry, now: i64) -> EntryItem {
    EntryItem {
        id: SharedString::from(entry.id.clone()),
        preview: SharedString::from(model::preview(&entry.text)),
        meta: SharedString::from(model::meta_line(entry, now)),
        pinned: entry.pinned,
        rtl: model::is_rtl(&entry.text),
    }
}

fn set_history(window: &AppWindow, entries: &[Entry], now: i64) {
    let items: Vec<EntryItem> = entries.iter().map(|entry| entry_item(entry, now)).collect();
    window.set_entries(ModelRc::new(VecModel::from(items)));
}

fn set_recent(window: &AppWindow, entries: &[Entry], now: i64) {
    let recent: Vec<EntryItem> = entries
        .iter()
        .take(RECENT_ON_DASHBOARD)
        .map(|entry| entry_item(entry, now))
        .collect();
    window.set_recent(ModelRc::new(VecModel::from(recent)));

    match entries.first() {
        Some(last) => {
            window.set_last_id(SharedString::from(last.id.clone()));
            window.set_last_preview(SharedString::from(model::preview(&last.text)));
            window.set_last_meta(SharedString::from(model::meta_line(last, now)));
            window.set_last_rtl(model::is_rtl(&last.text));
            window.set_last_time(SharedString::from(model::relative_time(last.ts, now)));
        }
        None => {
            window.set_last_id(SharedString::from(""));
            window.set_last_preview(SharedString::from(""));
            window.set_last_meta(SharedString::from(""));
            window.set_last_rtl(false);
            window.set_last_time(SharedString::from("—"));
        }
    }
}

fn apply(window: &AppWindow, update: Update, system_dark: bool, search_seq: &AtomicU64) {
    let now = cbh_core::ids::now_ms();
    match update {
        Update::Connection { online, label } => {
            window.set_online(online);
            window.set_connection_label(SharedString::from(label.clone()));
            window.set_searching(false);
            if online {
                window.set_banner(SharedString::from(""));
                window.set_banner_error(false);
            } else {
                window.set_banner(SharedString::from(messages::offline_banner(&label)));
                window.set_banner_error(true);
            }
        }
        Update::Snapshot { entries, stats, settings, ui } => {
            // While the user is searching, the list holds search results; a background refresh must
            // not replace them with the full history. The worker re-runs the search instead (see
            // the update bridge in main()).
            if window.get_query().is_empty() {
                set_history(window, &entries, now);
            }
            set_recent(window, &entries, now);
            window.set_stat_entries(stats.entries as i32);
            window.set_stat_pinned(stats.pinned as i32);
            window.set_stat_recent(stats.recent_entries as i32);
            window.set_stat_chars(stats.total_chars as i32);

            window.set_max_entries(settings.limits.max_entries as i32);
            window.set_retention_days(settings.limits.retention_days as i32);
            window.set_max_chars(settings.limits.max_chars as i32);
            window.set_monitoring(settings.monitoring_enabled);
            window.set_private_mode(settings.private_mode);
            window.set_detect_hints(settings.detect_password_hints);
            window.set_excluded_apps(SharedString::from(ipc::excluded_to_text(
                &settings.excluded_apps,
            )));

            window.set_theme_pref(theme_to_index(ui.theme));
            window.set_dark(theme::is_dark(ui.theme, system_dark));
            window.set_start_hidden(ui.start_hidden);
            window.set_searching(false);
        }
        Update::SearchResults { seq, entries } => {
            if seq == search_seq.load(Ordering::SeqCst) {
                set_history(window, &entries, now);
                window.set_selected(0);
                window.set_searching(false);
            }
        }
        Update::Ui(ui) => {
            window.set_theme_pref(theme_to_index(ui.theme));
            window.set_dark(theme::is_dark(ui.theme, system_dark));
            window.set_start_hidden(ui.start_hidden);
        }
        Update::Shortcut { current, default } => {
            window.set_shortcut(SharedString::from(current.clone()));
            if !default.is_empty() {
                window.set_shortcut_default(SharedString::from(default));
            }
            window.set_shortcut_draft(SharedString::from(current));
            window.set_shortcut_error(SharedString::from(""));
        }
        Update::ShortcutApplied(current) => {
            window.set_shortcut_draft(SharedString::from(current.clone()));
            window.set_shortcut(SharedString::from(current));
            window.set_shortcut_error(SharedString::from(""));
            window.set_banner(SharedString::from(messages::SHORTCUT_SAVED));
            window.set_banner_error(false);
        }
        Update::ShortcutError(text) => {
            window.set_shortcut_error(SharedString::from(text));
        }
        Update::Toast(text) => {
            window.set_banner(SharedString::from(text));
            window.set_banner_error(false);
        }
        Update::Error(text) => {
            window.set_banner(SharedString::from(text));
            window.set_banner_error(true);
        }
    }
}

const HELP: &str = "\
Clipboard History — desktop application for the Clipboard History service

USAGE:
    cbh-ui [OPTIONS]

OPTIONS:
    --hidden        Start without showing the window (the desktop entry opens it again)
    --probe         Headless check: run the read calls the window uses (Status, Stats, List,
                    Search, GetEntry, GetSettings, GetUiSettings, GetShortcut) and print JSON
    -h, --help      Show this help
    -V, --version   Show the version

The application is a client of the running cbh-daemon service; it never touches the database or
the clipboard directly. The GNOME extension keeps providing clipboard capture and the Super+V
popup.
";
