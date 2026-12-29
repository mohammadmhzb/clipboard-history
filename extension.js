import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {PrivacyManager} from './lib/privacy.js';
import {ClipboardMonitor} from './lib/monitor.js';
import {KeyboardShortcutManager} from './lib/shortcut.js';
import {ClipboardPopup} from './lib/popup.js';
import {ClipboardService} from './lib/service.js';
import {describeStatus, settingsFromGs} from './lib/protocol.js';

const PASTE_DELAY_MS = 120;

// Settings that the daemon needs. Everything else (theme, position, shortcut, auto-paste) stays a
// pure UI concern inside the shell.
const DAEMON_SETTINGS = [
    'max-entries',
    'retention-days',
    'max-entry-chars',
    'excluded-apps',
    'detect-password-hints',
    'monitoring-enabled',
    'private-mode',
];

export default class ClipboardHistoryExtension extends Extension {
    enable() {
        console.log('clipboard-history: enable() start');
        this._alive = true;
        // D-Bus Extension lifecycle state (org.clipboardhistory.Extension).
        // _ownerId is the numeric bus-ownership ID; _exported is the Gio.DBusExportedObject.
        // They are deliberately separate. _isLoaded is written only through _updateLoadedState().
        this._extensionLifecycle = (this._extensionLifecycle ?? 0) + 1;
        this._ownerId = 0;
        this._exported = null;
        this._dbusConnection = null;
        this._exportReady = false;
        this._initComplete = false;
        this._nameAcquired = false;
        this._settings = this.getSettings();
        this._signalIds = [];
        this._sources = new Set();

        // Read-only mirror of the history that Rust owns. The popup renders this; every mutation
        // goes through the service and the mirror is reloaded afterwards.
        this._entries = [];
        this._serviceState = {state: 'starting', pending: 0, status: null};
        this._warnedStorage = false;

        this._privacy = new PrivacyManager(key => this._settings.get_value(key).recursiveUnpack());
        this._monitor = new ClipboardMonitor({
            privacy: this._privacy,
            onText: (text, meta) => this._onClipboardText(text, meta),
        });
        this._shortcut = new KeyboardShortcutManager(this._settings, () => this._togglePopup());
        this._service = new ClipboardService({
            onEntries: entries => this._onEntries(entries),
            onState: state => this._onServiceState(state),
            onCopyRequested: text => this._copyToClipboard(text),
        });

        for (const key of DAEMON_SETTINGS) {
            this._signalIds.push(this._settings.connect(`changed::${key}`, () => this._pushSettings()));
        }
        this._lastClearRequest = this._settings.get_int('clear-history-request');
        this._signalIds.push(this._settings.connect('changed::clear-history-request', () => {
            const request = this._settings.get_int('clear-history-request');
            if (request === this._lastClearRequest) return;
            this._lastClearRequest = request;
            void this._service.clear(true);
        }));

        this._shortcut.enable();
        console.log(`clipboard-history: shortcut registered: ${this._settings.get_strv('toggle-shortcut')}`);

        // Starts the daemon through D-Bus activation if it is not running. Nothing here blocks.
        this._service.enable();
        this._pushSettings();

        this._monitor.enable();
        // A copy made while the shell was restarting would otherwise be lost; the daemon's
        // deduplication makes this a no-op when the clipboard already is the newest entry.
        this._monitor.captureCurrent();

        // ---- D-Bus Extension: org.clipboardhistory.Extension at /org/clipboardhistory/Extension ----
        const gen = this._extensionLifecycle;
        const self = this;
        const extensionXml = [
            '<node>',
            '  <interface name="org.clipboardhistory.Extension">',
            '    <method name="GetStatus">',
            '      <arg type="s" direction="out" name="status"/>',
            '    </method>',
            '    <signal name="Loaded"/>',
            '  </interface>',
            '</node>',
        ].join('\n');

        try {
            // wrapJSObject(introspection XML, implementation) -- argument order matters.
            this._exported = Gio.DBusExportedObject.wrapJSObject(extensionXml, this);
        } catch (err) {
            console.error(`clipboard-history: cannot create D-Bus extension object: ${err.message}`);
            this._exported = null;
            this._updateLoadedState(gen);
            return;
        }

        this._ownerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            'org.clipboardhistory.Extension',
            Gio.BusNameOwnerFlags.NONE,
            // onBusAcquired: we have a connection; export the object onto it.
            function onBusAcquired(connection, _name) {
                if (gen !== self._extensionLifecycle) return;
                self._dbusConnection = connection;
                try {
                    self._exported.export(connection, '/org/clipboardhistory/Extension');
                    self._exportReady = true;
                } catch (err) {
                    console.error(`clipboard-history: cannot export D-Bus extension object: ${err.message}`);
                    self._exportReady = false;
                    self._updateLoadedState(gen);
                    return;
                }
                // Readiness is derived from explicit conditions in _updateLoadedState().
                self._updateLoadedState(gen);
            },
            // onNameAcquired: we own the bus name -> readiness is derived in _updateLoadedState().
            function onNameAcquired(_connection, _name) {
                if (gen !== self._extensionLifecycle) return;
                self._nameAcquired = true;
                self._updateLoadedState(gen);
            },
            // onNameLost: we lost the bus name -> unexport and drop the connection reference.
            function onNameLost(_connection, _name) {
                if (gen !== self._extensionLifecycle) return;
                if (self._exported) {
                    try {
                        self._exported.unexport();
                    } catch {
                        // Best effort.
                    }
                    self._exported = null;
                }
                self._exportReady = false;
                self._nameAcquired = false;
                self._dbusConnection = null;
                self._updateLoadedState(gen);
            }
        );

        // All enable() initialization is complete. Readiness still requires
        // onNameAcquired to confirm bus-name ownership before _updateLoadedState
        // can report ready.
        this._initComplete = true;
        this._updateLoadedState(gen);
    }

    disable() {
        this._alive = false;
        // D-Bus Extension lifecycle cleanup (idempotent). Bump the generation so any in-flight
        // callbacks from this enable() are treated as stale and ignored.
        this._extensionLifecycle++;
        const gen = this._extensionLifecycle;

        if (this._exported) {
            try {
                this._exported.unexport();
            } catch {
                // Best effort: dropping the reference is enough on older shells.
            }
            this._exported = null;
        }
        if (this._ownerId) {
            try {
                Gio.bus_unown_name(this._ownerId);
            } catch {
                // Best effort.
            }
            this._ownerId = 0;
        }
        this._dbusConnection = null;
        this._exportReady = false;
        this._initComplete = false;
        this._nameAcquired = false;
        this._updateLoadedState(gen);

        this._popup?.destroy();
        this._popup = null;
        this._monitor?.disable();
        this._shortcut?.disable();
        for (const id of this._signalIds ?? []) this._settings.disconnect(id);
        this._signalIds = [];
        for (const id of this._sources ?? []) GLib.source_remove(id);
        this._sources = null;
        this._service?.disable();
        this._vkeyboard = null;
        this._entries = [];
        this._monitor = this._shortcut = this._service = this._privacy = this._settings = null;
    }

    _pushSettings() {
        if (!this._service) return;
        void this._service.updateSettings(
            settingsFromGs(key => this._settings.get_value(key).recursiveUnpack()));
    }

    _onClipboardText(text, meta) {
        console.log(`clipboard-history: captured text (${text.length} chars)`);
        this._service.add(text, meta);
    }

    _onEntries(entries) {
        this._entries = entries;
        this._popup?.refresh();
    }

    _onServiceState(state) {
        this._serviceState = state;
        this._popup?.setStatus(describeStatus(state));
        if (state.state === 'offline')
            console.log(`clipboard-history: service unavailable, ${state.pending} cop(y/ies) buffered`);
        const note = state.status?.note;
        if (state.status?.healthy === false && note && !this._warnedStorage) {
            this._warnedStorage = true;
            Main.notify('Clipboard History', `History storage is degraded: ${note}`);
        }
        if (state.status?.healthy) this._warnedStorage = false;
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
            source: {
                getEntries: () => this._entries,
                search: (query, limit) => this._service.search(query, limit),
                reload: () => this._service.refresh(),
            },
            statusText: describeStatus(this._serviceState),
            theme: this._resolveTheme(),
            position: this._settings.get_string('popup-position'),
            actions: {
                select: entry => this._restore(entry),
                togglePin: entry => this._service.pin(entry.id, !entry.pinned),
                remove: entry => this._service.remove(entry.id),
                clear: () => this._service.clear(true),
            },
        });
        const opened = this._popup.open();
        console.log(`clipboard-history: popup opened=${opened}`);
        if (!opened) {
            this._popup = null;
            return;
        }
        // The mirror may be stale after a long time; ask for a fresh page and the service state.
        void this._service.status();
        void this._service.refresh();
    }

    /**
     * A desktop client (the Slint application) asked for an entry to be put on the clipboard.
     * The shell performs the write because it is the reliable path on Wayland; the resulting
     * owner-changed event bumps the entry to the top, exactly like the popup's own restore.
     */
    _copyToClipboard(text) {
        if (typeof text !== 'string' || text === '') return;
        St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
        console.log(`clipboard-history: copied ${text.length} chars for a desktop client`);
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

    // ---- D-Bus Extension: org.clipboardhistory.Extension ----

    /** Returns 'loaded' once the extension has exported its D-Bus object and owns the bus name. */
    GetStatus() {
        return this._isLoaded ? 'loaded' : 'loading';
    }

    /**
     * Derives readiness from explicit lifecycle conditions (initialization done, object exported,
     * bus name acquired, active lifecycle) rather than accepting an arbitrary boolean.
     * `gen` is the lifecycle generation captured by the caller's closure; stale generations are
     * ignored. Emits Loaded() only on a real transition from not-ready to ready.
     */
    _updateLoadedState(gen) {
        if (gen !== this._extensionLifecycle) return;
        const ready =
            this._initComplete &&
            this._exportReady &&
            this._nameAcquired &&
            !!this._exported &&
            !!this._dbusConnection &&
            this._alive;
        if (ready === this._isLoaded) return;
        this._isLoaded = ready;
        if (ready && this._exported) {
            try {
                this._exported.emit_signal('Loaded', new GLib.Variant('()', []));
            } catch (err) {
                console.error(`clipboard-history: cannot emit Loaded signal: ${err.message}`);
            }
        }
    }
}
