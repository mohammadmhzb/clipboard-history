import Clutter from 'gi://Clutter';
import GLib from 'gi://GLib';
import St from 'gi://St';
import Shell from 'gi://Shell';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {gettext as _} from 'resource:///org/gnome/shell/extensions/extension.js';
import {filterEntries, previewMarkup, SearchController} from './search.js';

const MAX_RENDERED = 100;   // rows built at once; search still covers the whole history
const PANEL_W = 440;
const PANEL_H = 540;

/**
 * One popup instance per opening; everything is destroyed on close so nothing lingers in the shell.
 * `source` provides the data: getEntries() returns the current mirror, search(query) asks the Rust
 * service (optional), reload() refreshes the mirror. All three may be async.
 * actions: { select(entry), togglePin(entry), remove(entry), clear() } may return promises; the
 * popup reloads the mirror afterwards, so the visible list always matches the database.
 */
export class ClipboardPopup {
    constructor({source, theme, position, actions, onClosed, statusText = ''}) {
        this._source = source;
        this._theme = theme;           // 'dark' | 'light' (already resolved)
        this._position = position;     // 'center' | 'pointer'
        this._actions = actions;
        this._onClosed = onClosed;
        this._statusText = statusText;
        this._rows = [];               // [{actor, entry}]
        this._selected = 0;
        this.isOpen = false;
    }

    open() {
        try {
            return this._open();
        } catch (e) {
            // Never leave the modal grab behind: that would freeze the whole session.
            console.error(`clipboard-history: popup failed to open: ${e.message}\n${e.stack}`);
            this.isOpen = true;
            this.destroy();
            return false;
        }
    }

    _open() {
        const mon = Main.layoutManager.currentMonitor;
        const w = Math.min(PANEL_W, mon.width - 32);
        const h = Math.min(PANEL_H, mon.height - 64);

        this._overlay = new St.Widget({reactive: true, x: mon.x, y: mon.y, width: mon.width, height: mon.height});
        this._panel = new St.BoxLayout({
            style_class: `cbh-panel cbh-${this._theme}`, orientation: Clutter.Orientation.VERTICAL, reactive: true, width: w, height: h,
        });
        this._panel.set_pivot_point(0.5, 0.5);
        this._overlay.add_child(this._panel);

        let x = mon.x + (mon.width - w) / 2, y = mon.y + (mon.height - h) / 2;
        if (this._position === 'pointer') {
            const [px, py] = global.get_pointer();
            x = Math.min(Math.max(px - w / 2, mon.x + 8), mon.x + mon.width - w - 8);
            y = Math.min(Math.max(py - 24, mon.y + 8), mon.y + mon.height - h - 8);
        }
        this._panel.set_position(x - mon.x, y - mon.y);

        this._buildContents();
        Main.layoutManager.uiGroup.add_child(this._overlay);

        this._grab = Main.pushModal(this._overlay, {actionMode: Shell.ActionMode.POPUP});
        // The grab object's type differs between Shell versions (Shell 51 has no get_seat_state()),
        // so only check the seat state where the method exists.
        const seat = typeof this._grab?.get_seat_state === 'function' ? this._grab.get_seat_state() : null;
        if (!this._grab || (seat !== null && seat !== Clutter.GrabState.ALL)) {
            if (this._grab) Main.popModal(this._grab);
            this._grab = null;
            this._overlay.destroy();
            this._overlay = null;
            return false;
        }

        this._overlay.connect('captured-event', (_a, ev) => this._onEvent(ev));
        this._overlay.connect('button-press-event', (_a, ev) => {
            if (ev.get_source() === this._overlay) {   // click outside the panel
                this.destroy();
                return Clutter.EVENT_STOP;
            }
            return Clutter.EVENT_PROPAGATE;
        });

        this.isOpen = true;
        this._entry.grab_key_focus();
        this._search.run();

        const anim = St.Settings.get().enable_animations ? 160 : 0;
        this._panel.set({opacity: 0, scale_x: 0.96, scale_y: 0.96});
        this._panel.ease({opacity: 255, scale_x: 1, scale_y: 1, duration: anim, mode: Clutter.AnimationMode.EASE_OUT_QUAD});
        return true;
    }

    close() {
        if (!this.isOpen) return;
        this.isOpen = false;
        this._search?.destroy();
        if (this._grab) Main.popModal(this._grab);
        this._grab = null;
        this._status = null;      // the footer label dies with the panel
        const overlay = this._overlay;
        this._overlay = null;
        const dur = St.Settings.get().enable_animations ? 110 : 0;
        this._panel.ease({
            opacity: 0, scale_x: 0.97, scale_y: 0.97, duration: dur, mode: Clutter.AnimationMode.EASE_IN_QUAD,
            onComplete: () => overlay.destroy(),
        });
        this._onClosed?.();
    }

    /** Immediate teardown used when the extension is disabled. */
    destroy() {
        if (this.isOpen) {
            this.isOpen = false;
            this._search?.destroy();
            if (this._grab) Main.popModal(this._grab);
            this._grab = null;
            this._overlay?.destroy();
            this._overlay = null;
            this._status = null;
        }
    }

    // ---- UI construction -------------------------------------------------------------------

    _buildContents() {
        this._entry = new St.Entry({
            style_class: 'cbh-search', hint_text: _('Search clipboard…'), can_focus: true, x_expand: true,
        });
        this._entry.set_primary_icon(new St.Icon({icon_name: 'edit-find-symbolic', style_class: 'cbh-search-icon'}));
        this._panel.add_child(this._entry);

        this._search = new SearchController({
            getEntries: () => this._source.getEntries(),
            onResults: (results, q) => {
                this._render(results, q);
                void this._searchRemote(q);
            },
            schedule: (fn, ms) => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => { fn(); return GLib.SOURCE_REMOVE; }),
            cancel: id => GLib.source_remove(id),
        });
        this._entry.clutter_text.connect('text-changed', () => {
            this._selected = 0;
            this._search.setQuery(this._entry.get_text());
        });

        this._scroll = new St.ScrollView({
            style_class: 'cbh-scroll', overlay_scrollbars: true, x_expand: true, y_expand: true,
            hscrollbar_policy: St.PolicyType.NEVER, vscrollbar_policy: St.PolicyType.AUTOMATIC,
        });
        this._list = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style_class: 'cbh-list'});
        this._scroll.set_child(this._list);
        this._panel.add_child(this._scroll);

        const footer = new St.BoxLayout({style_class: 'cbh-footer', x_expand: true});
        footer.add_child(new St.Label({
            text: _('↑↓ navigate · Enter copy · Ctrl+P pin · Del remove'), style_class: 'cbh-hint',
            x_expand: true, y_align: Clutter.ActorAlign.CENTER,
        }));
        const clear = new St.Button({label: _('Clear all'), style_class: 'cbh-clear', can_focus: false});
        clear.connect('clicked', () => {
            void this._clearAll();
        });
        footer.add_child(clear);
        this._panel.add_child(footer);

        // Shown only when the service is unavailable or the storage is degraded.
        this._status = new St.Label({
            text: this._statusText, style_class: 'cbh-status', visible: this._statusText !== '',
            x_align: Clutter.ActorAlign.CENTER,
        });
        this._panel.add_child(this._status);
    }

    _render(results, query) {
        this._list.destroy_all_children();
        this._rows = [];

        const pinned = results.filter(e => e.pinned);
        const recent = results.filter(e => !e.pinned).slice(0, MAX_RENDERED);

        if (pinned.length + recent.length === 0) {
            this._list.add_child(this._emptyState(query));
            return;
        }
        if (pinned.length) {
            this._list.add_child(new St.Label({text: _('Pinned'), style_class: 'cbh-section'}));
            pinned.forEach(e => this._addRow(e, query));
        }
        if (recent.length) {
            if (pinned.length) this._list.add_child(new St.Label({text: _('Recent'), style_class: 'cbh-section'}));
            recent.forEach(e => this._addRow(e, query));
        }
        this._selected = Math.min(this._selected, this._rows.length - 1);
        this._updateSelection();
    }

    _emptyState(query) {
        const box = new St.BoxLayout({orientation: Clutter.Orientation.VERTICAL, style_class: 'cbh-empty', x_expand: true, y_expand: true,
            y_align: Clutter.ActorAlign.CENTER});
        box.add_child(new St.Icon({icon_name: 'edit-paste-symbolic', icon_size: 48, style_class: 'cbh-empty-icon',
            x_align: Clutter.ActorAlign.CENTER}));
        box.add_child(new St.Label({
            text: query.trim() ? _('No matches') : _('Nothing copied yet'),
            style_class: 'cbh-empty-title', x_align: Clutter.ActorAlign.CENTER,
        }));
        if (!query.trim())
            box.add_child(new St.Label({text: _('Text you copy will show up here.'), style_class: 'cbh-hint',
                x_align: Clutter.ActorAlign.CENTER}));
        return box;
    }

    _addRow(entry, query) {
        const index = this._rows.length;
        const row = new St.Button({style_class: 'cbh-row', x_expand: true, can_focus: false, track_hover: true});
        const box = new St.BoxLayout({x_expand: true});
        row.set_child(box);

        const label = new St.Label({style_class: 'cbh-preview', x_expand: true, y_align: Clutter.ActorAlign.CENTER});
        // Pango picks the base direction per paragraph, which is what makes Persian/RTL text render correctly.
        label.clutter_text.set({line_wrap: true, use_markup: true});
        label.clutter_text.set_markup(previewMarkup(entry.text, query));
        box.add_child(label);

        if (index < 9)
            box.add_child(new St.Label({text: String(index + 1), style_class: 'cbh-index', y_align: Clutter.ActorAlign.CENTER}));

        const pin = new St.Button({style_class: 'cbh-icon-button', can_focus: false, y_align: Clutter.ActorAlign.CENTER,
            child: new St.Icon({icon_name: 'view-pin-symbolic', icon_size: 14})});
        if (entry.pinned) pin.add_style_pseudo_class('checked');
        pin.connect('clicked', () => this._togglePin(entry));
        box.add_child(pin);

        const del = new St.Button({style_class: 'cbh-icon-button', can_focus: false, y_align: Clutter.ActorAlign.CENTER,
            child: new St.Icon({icon_name: 'edit-delete-symbolic', icon_size: 14})});
        del.connect('clicked', () => this._remove(entry));
        box.add_child(del);

        row.connect('clicked', () => this._choose(entry));
        this._list.add_child(row);
        this._rows.push({actor: row, entry});
    }

    // ---- behaviour -------------------------------------------------------------------------

    _choose(entry) {
        this.close();
        this._actions.select(entry);
    }

    async _togglePin(entry) {
        try {
            await this._actions.togglePin(entry);
        } catch (e) {
            console.error(`clipboard-history: pin failed: ${e.message}`);
        }
        await this._refresh();
    }

    async _remove(entry) {
        try {
            await this._actions.remove(entry);
        } catch (e) {
            console.error(`clipboard-history: remove failed: ${e.message}`);
        }
        await this._refresh();
    }

    async _clearAll() {
        try {
            await this._actions.clear();
        } catch (e) {
            console.error(`clipboard-history: clear failed: ${e.message}`);
        }
        await this._refresh();
    }

    /** Reloads the mirror from the service, then re-renders the current query. */
    async _refresh() {
        try {
            await this._source.reload?.();
        } catch (e) {
            console.error(`clipboard-history: reload failed: ${e.message}`);
        }
        if (!this.isOpen) return;
        this._search.run();
    }

    /**
     * The local filter gives an instant answer; the service answer replaces it. Rust owns the
     * history, so its result is what the user ends up seeing.
     */
    async _searchRemote(query) {
        if (!this.isOpen || typeof this._source.search !== 'function') return;
        let results;
        try {
            results = await this._source.search(query);
        } catch {
            return;
        }
        if (!results || !this.isOpen) return;
        if (this._entry.get_text() !== query) return;   // the user typed on
        this._render(results, query);
    }

    /** Re-renders from the mirror; called when new entries arrive while the popup is open. */
    refresh() {
        if (!this.isOpen) return;
        this._search.run();
    }

    setStatus(text) {
        this._statusText = text ?? '';
        if (!this._status) return;
        this._status.set_text(this._statusText);
        this._status.visible = this._statusText !== '';
    }

    _move(delta) {
        if (!this._rows.length) return;
        this._selected = Math.min(Math.max(this._selected + delta, 0), this._rows.length - 1);
        this._updateSelection();
    }

    _updateSelection() {
        this._rows.forEach((r, i) => {
            if (i === this._selected) r.actor.add_style_pseudo_class('selected');
            else r.actor.remove_style_pseudo_class('selected');
        });
        this._scrollToSelected();
    }

    // The ScrollView's adjustment accessor differs between Shell versions (vscroll.adjustment was
    // removed/renamed), so try the known spellings instead of assuming one.
    _vadjustment() {
        const sv = this._scroll;
        return sv.vadjustment ?? sv.get_vadjustment?.() ?? sv.vscroll?.adjustment ?? null;
    }

    _scrollToSelected() {
        const cur = this._rows[this._selected]?.actor;
        const adj = this._vadjustment();
        if (!cur || !adj) {
            if (!this._warnedNoAdj) {
                this._warnedNoAdj = true;
                console.error('clipboard-history: cannot find the scroll adjustment; keyboard scrolling disabled');
            }
            return;
        }
        if (this._selected === 0) {      // first row: show the section header above it too
            adj.value = adj.lower ?? 0;
            return;
        }
        // Row allocations are relative to the list inside the scroll view.
        const box = cur.get_allocation_box();
        const top = adj.value, page = adj.page_size;
        if (box.y1 - 4 < top) adj.value = Math.max(adj.lower ?? 0, box.y1 - 4);
        else if (box.y2 + 4 > top + page) adj.value = box.y2 + 4 - page;
    }

    _onEvent(event) {
        try {
            return this._handleKey(event);
        } catch (e) {
            console.error(`clipboard-history: key handler failed: ${e.message}\n${e.stack}`);
            this.destroy();
            return Clutter.EVENT_STOP;
        }
    }

    _handleKey(event) {
        if (event.type() !== Clutter.EventType.KEY_PRESS) return Clutter.EVENT_PROPAGATE;
        const sym = event.get_key_symbol();
        const ctrl = (event.get_state() & Clutter.ModifierType.CONTROL_MASK) !== 0;
        const cur = this._rows[this._selected]?.entry;
        const searchEmpty = this._entry.get_text() === '';

        switch (sym) {
        case Clutter.KEY_Escape:
            this.close();
            return Clutter.EVENT_STOP;
        case Clutter.KEY_Up: case Clutter.KEY_KP_Up:
            this._move(-1); return Clutter.EVENT_STOP;
        case Clutter.KEY_Down: case Clutter.KEY_KP_Down:
            this._move(1); return Clutter.EVENT_STOP;
        case Clutter.KEY_Page_Up:
            this._move(-5); return Clutter.EVENT_STOP;
        case Clutter.KEY_Page_Down:
            this._move(5); return Clutter.EVENT_STOP;
        case Clutter.KEY_Return: case Clutter.KEY_KP_Enter: case Clutter.KEY_ISO_Enter:
            if (cur) this._choose(cur);
            return Clutter.EVENT_STOP;
        case Clutter.KEY_Delete: case Clutter.KEY_KP_Delete:
            // With text in the search box, Delete edits the text; Ctrl+Delete always removes the entry.
            if (cur && (ctrl || searchEmpty)) { this._remove(cur); return Clutter.EVENT_STOP; }
            return Clutter.EVENT_PROPAGATE;
        case Clutter.KEY_BackSpace:
            if (ctrl) {
                this._entry.set_text('');
                this._search.run();
                return Clutter.EVENT_STOP;
            }
            return Clutter.EVENT_PROPAGATE;
        case Clutter.KEY_f: case Clutter.KEY_F:
            if (ctrl) { this._entry.grab_key_focus(); return Clutter.EVENT_STOP; }
            return Clutter.EVENT_PROPAGATE;
        case Clutter.KEY_p: case Clutter.KEY_P:
            if (ctrl && cur) { this._togglePin(cur); return Clutter.EVENT_STOP; }
            return Clutter.EVENT_PROPAGATE;
        default:
            if (ctrl && sym >= Clutter.KEY_1 && sym <= Clutter.KEY_9) {
                const r = this._rows[sym - Clutter.KEY_1];
                if (r) this._choose(r.entry);
                return Clutter.EVENT_STOP;
            }
            return Clutter.EVENT_PROPAGATE;
        }
    }
}
