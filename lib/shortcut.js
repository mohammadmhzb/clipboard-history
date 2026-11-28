import Gio from 'gi://Gio';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const NAME = 'toggle-shortcut';

/**
 * Registers the global shortcut through Main.wm.addKeybinding (the supported path on Wayland).
 *
 * GNOME already binds <Super>V to "toggle notification list" (org.gnome.shell.keybindings). Two
 * bindings on the same accelerator would conflict, so while the extension is enabled we remove our
 * accelerator from those shell keys and put the original values back on disable(). The originals are
 * persisted in the 'conflict-backup' setting so a Shell crash cannot lose them.
 */
export class KeyboardShortcutManager {
    constructor(settings, callback) {
        this._settings = settings;
        this._callback = callback;
        this._shell = new Gio.Settings({schema_id: 'org.gnome.shell.keybindings'});
        this._changedId = 0;
    }

    enable() {
        this._apply();
        this._changedId = this._settings.connect(`changed::${NAME}`, () => {
            Main.wm.removeKeybinding(NAME);
            this._restore();
            this._apply();
        });
    }

    disable() {
        if (this._changedId) this._settings.disconnect(this._changedId);
        this._changedId = 0;
        Main.wm.removeKeybinding(NAME);
        this._restore();
    }

    _apply() {
        try { this._freeConflicts(); } catch (e) { console.error(`clipboard-history: freeing conflicts failed: ${e.message}`); }
        const action = Main.wm.addKeybinding(NAME, this._settings, Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW, this._callback);
        console.log(`clipboard-history: addKeybinding returned ${action}`);
    }

    _loadBackup() {
        try { return JSON.parse(this._settings.get_string('conflict-backup')) ?? {}; } catch { return {}; }
    }

    _saveBackup(b) {
        this._settings.set_string('conflict-backup', JSON.stringify(b));
    }

    _freeConflicts() {
        const mine = this._settings.get_strv(NAME).map(a => a.toLowerCase());
        if (mine.length === 0) return;
        const backup = this._loadBackup();
        const schema = this._shell.settings_schema;
        for (const key of schema.list_keys()) {
            if (schema.get_key(key).get_value_type().dup_string() !== 'as') continue;
            const cur = this._shell.get_strv(key);
            if (!cur.some(a => mine.includes(a.toLowerCase()))) continue;
            if (!(key in backup)) backup[key] = cur;
            this._shell.set_strv(key, cur.filter(a => !mine.includes(a.toLowerCase())));
        }
        this._saveBackup(backup);
    }

    _restore() {
        const backup = this._loadBackup();
        for (const [key, original] of Object.entries(backup)) {
            try { this._shell.set_strv(key, original); } catch { /* key vanished in this shell version */ }
        }
        this._saveBackup({});
    }
}
