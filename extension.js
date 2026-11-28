import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {ClipboardHistory} from './lib/history.js';
import {HistoryStorage} from './lib/storage.js';
import {PrivacyManager} from './lib/privacy.js';
import {ClipboardMonitor} from './lib/monitor.js';
import {KeyboardShortcutManager} from './lib/shortcut.js';
import {ClipboardPopup} from './lib/popup.js';

const PASTE_DELAY_MS = 120;

export default class ClipboardHistoryExtension extends Extension {
    enable() {
        console.log('clipboard-history: enable() start');
        this._alive = true;
        this._settings = this.getSettings();
        this._signalIds = [];
        this._sources = new Set();

        this._history = new ClipboardHistory();
        this._applyLimits();
        this._storage = new HistoryStorage(GLib.build_filenamev([GLib.get_user_data_dir(), this.uuid]));
        this._privacy = new PrivacyManager(key => this._settings.get_value(key).recursiveUnpack());
        this._monitor = new ClipboardMonitor({privacy: this._privacy, onText: t => this._onClipboardText(t)});
        this._shortcut = new KeyboardShortcutManager(this._settings, () => this._togglePopup());

        for (const key of ['max-entries', 'retention-days', 'max-entry-chars']) {
            this._signalIds.push(this._settings.connect(`changed::${key}`, () => {
                this._applyLimits();
                if (this._history.prune()) this._save();
            }));
        }
        this._lastClearRequest = this._settings.get_int('clear-history-request');
        this._signalIds.push(this._settings.connect('changed::clear-history-request', () => {
            const n = this._settings.get_int('clear-history-request');
            if (n !== this._lastClearRequest) {
                this._lastClearRequest = n;
                this._history.clear();
                this._save();
            }
        }));

        this._shortcut.enable();
        console.log(`clipboard-history: shortcut registered: ${this._settings.get_strv('toggle-shortcut')}`);

        // Start capturing only once the stored history is loaded, so loading can't overwrite new entries.
        this._storage.load((data, problem) => {
            if (!this._alive) return;
            if (problem) this._reportStorageProblem(problem);
            if (data) this._history.load(data);
            if (this._history.prune()) this._save();
            this._monitor.enable();
            console.log(`clipboard-history: monitor started, ${this._history.entries.length} entries loaded`);
        });
    }

    disable() {
        this._alive = false;
        this._popup?.destroy();
        this._popup = null;
        this._monitor?.disable();
        this._shortcut?.disable();
        for (const id of this._signalIds ?? []) this._settings.disconnect(id);
        this._signalIds = [];
        for (const id of this._sources ?? []) GLib.source_remove(id);
        this._sources = null;
        this._storage?.destroy();     // flushes pending writes synchronously
        this._vkeyboard = null;
        this._monitor = this._shortcut = this._storage = this._history = this._privacy = this._settings = null;
    }

    _applyLimits() {
        this._history.maxEntries = this._settings.get_int('max-entries');
        this._history.retentionDays = this._settings.get_int('retention-days');
        this._history.maxChars = this._settings.get_int('max-entry-chars');
    }

    _reportStorageProblem({backupPath}) {
        Main.notify('Clipboard History',
            'The saved history could not be read completely. The file was left unchanged and new ' +
            'copies are not being saved.' + (backupPath ? ` Backup: ${backupPath}` : ''));
    }

    _save() {
        this._storage.scheduleSave(() => this._history.serialize());
    }

    _onClipboardText(text) {
        // The monitor already checked privacy; private mode never reaches this point.
        console.log(`clipboard-history: captured text (${text.length} chars)`);
        if (this._history.add(text)) {
            this._save();
            if (this._popup?.isOpen) this._popup._search.run();
        }
    }

    _resolveTheme() {
        const pref = this._settings.get_string('theme');
        if (pref !== 'system') return pref;
        const iface = new Gio.Settings({schema_id: 'org.gnome.desktop.interface'});
        return iface.get_string('color-scheme') === 'prefer-dark' ? 'dark' : 'light';
    }

    _togglePopup() {
        console.log('clipboard-history: shortcut pressed');
        if (this._popup?.isOpen) {
            this._popup.close();
            return;
        }
        this._popup = new ClipboardPopup({
            history: this._history,
            theme: this._resolveTheme(),
            position: this._settings.get_string('popup-position'),
            actions: {
                select: entry => this._restore(entry),
                togglePin: entry => { this._history.togglePin(entry.id); this._save(); },
                remove: entry => { this._history.remove(entry.id); this._save(); },
                clear: () => { this._history.clear(); this._save(); },
            },
        });
        const opened = this._popup.open();
        console.log(`clipboard-history: popup opened=${opened}`);
        if (!opened) this._popup = null;
    }

    /**
     * Copy the entry back to the clipboard. This is the guaranteed, supported part.
     * Automatic paste is opt-in (see _paste) because the shell has no official "paste into the
     * previously focused app" API.
     */
    _restore(entry) {
        St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, entry.text);
        if (!this._settings.get_boolean('auto-paste')) return;
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, PASTE_DELAY_MS, () => {
            this._sources?.delete(id);
            this._paste();
            return GLib.SOURCE_REMOVE;
        });
        this._sources.add(id);
    }

    // Experimental, off by default: a compositor-side virtual keyboard sends Ctrl+V to whichever
    // window has focus once our popup has released its grab. Terminals need Ctrl+Shift+V and will not paste.
    _paste() {
        try {
            const seat = Clutter.get_default_backend().get_default_seat();
            this._vkeyboard ??= seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
            const t = () => GLib.get_monotonic_time();
            const P = Clutter.KeyState.PRESSED, R = Clutter.KeyState.RELEASED;
            this._vkeyboard.notify_keyval(t(), Clutter.KEY_Control_L, P);
            this._vkeyboard.notify_keyval(t(), Clutter.KEY_v, P);
            this._vkeyboard.notify_keyval(t(), Clutter.KEY_v, R);
            this._vkeyboard.notify_keyval(t(), Clutter.KEY_Control_L, R);
        } catch (e) {
            console.error(`clipboard-history: auto-paste failed (${e.message}); entry is on the clipboard, press Ctrl+V`);
        }
    }
}
