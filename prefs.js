import Adw from 'gi://Adw';
import Gdk from 'gi://Gdk';
import Gio from 'gi://Gio';
import Gtk from 'gi://Gtk';
import {ExtensionPreferences, gettext as _} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

export default class ClipboardHistoryPrefs extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const s = this.getSettings();
        const page = new Adw.PreferencesPage({title: _('Clipboard History'), icon_name: 'edit-paste-symbolic'});
        window.add(page);

        // --- Shortcut & behaviour
        const general = new Adw.PreferencesGroup({title: _('General')});
        page.add(general);
        general.add(this._shortcutRow(window, s));
        general.add(this._combo(s, 'theme', _('Theme'), [['system', _('System')], ['dark', _('Dark')], ['light', _('Light')]]));
        general.add(this._combo(s, 'popup-position', _('Popup position'), [['center', _('Screen centre')], ['pointer', _('Near pointer')]]));
        general.add(new Adw.ActionRow({
            title: _('Launch at login'),
            subtitle: _('Handled by GNOME: an enabled extension starts with your session automatically.'),
        }));
        const autoPaste = new Adw.SwitchRow({
            title: _('Auto-paste after selecting (experimental)'),
            subtitle: _('Sends Ctrl+V to the focused app. Off by default; terminals need Ctrl+Shift+V and will not paste.'),
        });
        s.bind('auto-paste', autoPaste, 'active', Gio.SettingsBindFlags.DEFAULT);
        general.add(autoPaste);

        // --- History
        const hist = new Adw.PreferencesGroup({title: _('History')});
        page.add(hist);
        hist.add(this._spin(s, 'max-entries', _('Maximum entries'), _('Pinned entries do not count.'), 10, 5000, 10));
        hist.add(this._spin(s, 'retention-days', _('Retention (days)'), _('0 keeps entries until the limit is reached. Pinned entries are never deleted.'), 0, 3650, 1));
        hist.add(this._spin(s, 'max-entry-chars', _('Ignore entries longer than (characters)'), null, 100, 5000000, 1000));
        const clear = new Adw.ActionRow({title: _('Clear history'), subtitle: _('Removes all unpinned entries.')});
        const clearBtn = new Gtk.Button({label: _('Clear'), valign: Gtk.Align.CENTER, css_classes: ['destructive-action']});
        clearBtn.connect('clicked', () => s.set_int('clear-history-request', s.get_int('clear-history-request') + 1));
        clear.add_suffix(clearBtn);
        hist.add(clear);

        // --- Privacy
        const priv = new Adw.PreferencesGroup({
            title: _('Privacy'),
            description: _('History is stored only on this computer, in a file readable only by you. Nothing is sent over the network and contents are never logged.'),
        });
        page.add(priv);
        for (const [key, title, sub] of [
            ['monitoring-enabled', _('Record clipboard'), _('Turn off to pause monitoring.')],
            ['private-mode', _('Private mode'), _('Nothing copied is recorded or saved while this is on.')],
            ['detect-password-hints', _('Skip password-manager secrets'), _('Only works for apps that flag secrets (e.g. KeePassXC); it is not general sensitive-data detection.')],
        ]) {
            const row = new Adw.SwitchRow({title, subtitle: sub});
            s.bind(key, row, 'active', Gio.SettingsBindFlags.DEFAULT);
            priv.add(row);
        }
        const excl = new Adw.EntryRow({title: _('Excluded apps (comma-separated window classes or app ids)'), show_apply_button: true});
        excl.text = s.get_strv('excluded-apps').join(', ');
        excl.connect('apply', () => s.set_strv('excluded-apps',
            excl.text.split(',').map(x => x.trim()).filter(Boolean)));
        priv.add(excl);
    }

    _spin(s, key, title, subtitle, lo, hi, step) {
        const row = new Adw.SpinRow({title, adjustment: new Gtk.Adjustment({lower: lo, upper: hi, step_increment: step, page_increment: step * 10})});
        if (subtitle) row.subtitle = subtitle;
        s.bind(key, row, 'value', Gio.SettingsBindFlags.DEFAULT);
        return row;
    }

    _combo(s, key, title, choices) {
        const row = new Adw.ComboRow({title, model: Gtk.StringList.new(choices.map(c => c[1]))});
        const sync = () => { row.selected = Math.max(0, choices.findIndex(c => c[0] === s.get_string(key))); };
        sync();
        row.connect('notify::selected', () => s.set_string(key, choices[row.selected][0]));
        return row;
    }

    _shortcutRow(window, s) {
        const row = new Adw.ActionRow({title: _('Toggle shortcut')});
        const label = new Gtk.ShortcutLabel({accelerator: s.get_strv('toggle-shortcut').join(' '), valign: Gtk.Align.CENTER});
        const btn = new Gtk.Button({label: _('Change…'), valign: Gtk.Align.CENTER});
        row.add_suffix(label);
        row.add_suffix(btn);
        s.connect('changed::toggle-shortcut', () => { label.accelerator = s.get_strv('toggle-shortcut').join(' '); });

        btn.connect('clicked', () => {
            const dlg = new Adw.Window({
                modal: true, transient_for: window, title: _('Set shortcut'), default_width: 380, default_height: 200,
                content: new Adw.StatusPage({
                    title: _('Press the new shortcut'),
                    description: _('Esc cancels · Backspace resets to Super+V'),
                    icon_name: 'input-keyboard-symbolic',
                }),
            });
            const ctl = new Gtk.EventControllerKey();
            ctl.connect('key-pressed', (_c, keyval, _keycode, state) => {
                const mask = state & Gtk.accelerator_get_default_mod_mask();
                if (!mask && keyval === Gdk.KEY_Escape) { dlg.close(); return true; }
                if (!mask && keyval === Gdk.KEY_BackSpace) { s.reset('toggle-shortcut'); dlg.close(); return true; }
                if (!mask || !Gtk.accelerator_valid(keyval, mask)) return true;
                s.set_strv('toggle-shortcut', [Gtk.accelerator_name(keyval, mask)]);
                dlg.close();
                return true;
            });
            dlg.add_controller(ctl);
            dlg.present();
        });
        return row;
    }
}
