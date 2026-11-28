import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import St from 'gi://St';

const DEBOUNCE_MS = 30;

/**
 * Event-driven clipboard monitor (no polling).
 *
 * GNOME Shell is the Wayland compositor, so it sees every selection ownership change through
 * `global.display.get_selection()` ('owner-changed'). Content is then read with St.Clipboard,
 * which works for the compositor even though ordinary Wayland clients cannot read the clipboard
 * while unfocused.
 *
 * Privacy checks run BEFORE the text is read, so excluded/sensitive content is never fetched.
 */
export class ClipboardMonitor {
    constructor({privacy, onText}) {
        this._privacy = privacy;
        this._onText = onText;
        this._timeout = 0;
        this._id = 0;
        this._appIds = [];
    }

    enable() {
        this._clipboard = St.Clipboard.get_default();
        this._selection = global.display.get_selection();
        this._id = this._selection.connect('owner-changed', (_sel, type) => {
            if (type !== Meta.SelectionType.SELECTION_CLIPBOARD) return;
            this._appIds = this._focusedAppIds(); // captured now: focus may move before we read
            if (this._timeout) GLib.source_remove(this._timeout);
            // Some apps announce ownership twice in quick succession; coalesce.
            this._timeout = GLib.timeout_add(GLib.PRIORITY_DEFAULT, DEBOUNCE_MS, () => {
                this._timeout = 0;
                this._read();
                return GLib.SOURCE_REMOVE;
            });
        });
    }

    disable() {
        if (this._id) this._selection.disconnect(this._id);
        this._id = 0;
        if (this._timeout) GLib.source_remove(this._timeout);
        this._timeout = 0;
        this._clipboard = null;
        this._selection = null;
    }

    // Best effort: Wayland does not tell us which client owns the selection, only which window has
    // focus. Usually that is the app the user just copied from.
    _focusedAppIds() {
        const w = global.display.focus_window;
        if (!w) return [];
        const ids = [];
        try { ids.push(w.get_wm_class(), w.get_gtk_application_id(), w.get_sandboxed_app_id?.()); } catch { /* ignore */ }
        return ids.filter(Boolean);
    }

    _read() {
        if (!this._clipboard) return;
        let mimeTypes = [];
        try {
            mimeTypes = this._clipboard.get_mimetypes(St.ClipboardType.CLIPBOARD) ?? [];
        } catch { /* older/odd shells: treat as unknown */ }

        const decision = this._privacy.evaluate({mimeTypes, appIds: this._appIds});
        if (!decision.capture) return;

        this._clipboard.get_text(St.ClipboardType.CLIPBOARD, (_c, text) => {
            if (this._clipboard && typeof text === 'string' && text.length > 0)
                this._onText(text, {appIds: this._appIds, mimeTypes});
        });
    }

    /**
     * Reads the clipboard once, applying the same privacy checks. Used at start-up so a copy made
     * while the shell was restarting is not lost; the service deduplicates it if it is old news.
     */
    captureCurrent() {
        if (!this._clipboard) return;
        this._appIds = this._focusedAppIds();
        this._read();
    }
}
