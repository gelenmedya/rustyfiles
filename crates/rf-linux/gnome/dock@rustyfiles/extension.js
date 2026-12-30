// GNOME Shell owns the list of native windows. XWayland's list only covers X11.
// This optional extension has no panel, key bindings or public D-Bus methods.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const path = '/com/rustyfiles/Dock';
const iface = 'com.rustyfiles.Dock';

function visible(w) {
    return w.get_client_type() === Meta.WindowClientType.WAYLAND &&
        !w.skip_taskbar && [Meta.WindowType.NORMAL, Meta.WindowType.DIALOG,
            Meta.WindowType.MODAL_DIALOG].includes(w.get_window_type());
}

function appId(w) {
    const app = Shell.WindowTracker.get_default().get_window_app(w);
    const id = app?.get_id();
    return id && !id.startsWith('window:') ? id.replace(/\.desktop$/i, '') :
        w.get_gtk_application_id() || w.get_wm_class() || '';
}

export default class Dock extends Extension {
    enable() {
        this._watch = Gio.bus_watch_name(Gio.BusType.SESSION, 'com.rustyfiles.LinuxDock',
            Gio.BusNameWatcherFlags.NONE, (_bus, _name, owner) => this._attach(owner),
            () => this._detach());
    }

    disable() {
        Gio.bus_unwatch_name(this._watch);
        if (this._owner)
            this._send('Detached', null);
        this._detach();
    }

    _attach(owner) {
        this._detach();
        this._owner = owner;
        this._cancel = new Gio.Cancellable();
        this._windows = new Map();
        this._islands = new Map();
        this._signals = [
            global.display.connect('window-created', (_display, win) => {
                this._add(win);
                if (win.get_client_type() === Meta.WindowClientType.X11)
                    this._watchIslands();
            }),
            global.display.connect('notify::focus-window', () => this._changed()),
        ];
        this._workspace = global.workspace_manager.connect('active-workspace-changed', () => this._changed());
        // Wallpaper clicks don't change XWayland focus. Only listen on the
        // desktop, and leave the click itself to Shell (#4875).
        this._background = global.window_group.get_children().find(a => a instanceof Meta.BackgroundGroup);
        this._presses = new Map();
        const watch = actor => {
            const press = actor.connect('captured-event', (_actor, event) => {
                if (event.type() === Clutter.EventType.BUTTON_PRESS)
                    this._send('DesktopPressed', null);
                return Clutter.EVENT_PROPAGATE;
            });
            const gone = actor.connect('destroy', () => this._presses.delete(actor));
            this._presses.set(actor, [press, gone]);
        };
        for (const actor of this._background?.get_children() ?? [])
            watch(actor);
        this._added = this._background?.connect('child-added', (_group, actor) => watch(actor));
        for (const actor of global.get_window_actors())
            this._add(actor.meta_window);
        this._watchIslands();
        this._changed();
        this._next();
    }

    _detach() {
        if (!this._owner)
            return;
        this._owner = null;
        this._cancel.cancel();
        this._cancel = null;
        if (this._pending)
            GLib.Source.remove(this._pending);
        this._pending = 0;
        for (const id of this._signals)
            global.display.disconnect(id);
        global.workspace_manager.disconnect(this._workspace);
        if (this._added)
            this._background.disconnect(this._added);
        this._background = null;
        this._added = 0;
        this._signals = [];
        if (this._scan)
            GLib.Source.remove(this._scan);
        this._scan = 0;
        if (this._leave)
            GLib.Source.remove(this._leave);
        this._leave = 0;
        for (const [surface, ids] of [...this._islands, ...this._presses]) {
            for (const id of ids)
                surface.disconnect(id);
        }
        this._islands = null;
        this._presses = null;
        for (const id of this._windows.keys())
            this._remove(id);
        this._windows = null;
    }

    // On a direct move to a Wayland client XWayland can retain its last
    // pointer position indefinitely. Follow only the dock's own surfaces.
    // GPUI sets their dock type just after mapping the X11 windows.
    _watchIslands() {
        if (this._scan)
            return;
        this._scan = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
            this._scan = 0;
            const actors = global.get_window_actors();
            const panels = actors.filter(({meta_window: w}) =>
                w?.get_window_type() === Meta.WindowType.DOCK && w.get_wm_class() === 'RustyFiles');
            const pids = new Set(panels.map(a => a.meta_window.get_pid()).filter(pid => pid > 0));
            for (const actor of actors) {
                const win = actor.meta_window;
                // The dock's passive previews are separate X11 notification windows.
                if (!panels.includes(actor) && !(win?.get_window_type() === Meta.WindowType.NOTIFICATION &&
                    pids.has(win.get_pid())))
                    continue;
                for (const surface of actor.get_children()) {
                    if (this._islands.has(surface))
                        continue;
                    const leave = surface.connect('notify::has-pointer', () => {
                        if (surface.has_pointer || this._leave)
                            return;
                        // Give the pointer time to cross the gap to a preview.
                        this._leave = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 120, () => {
                            this._leave = 0;
                            if (![...this._islands.keys()].some(s => s.has_pointer))
                                this._send('PointerLeft', null);
                            return GLib.SOURCE_REMOVE;
                        });
                    });
                    const gone = surface.connect('destroy', () => this._islands.delete(surface));
                    this._islands.set(surface, [leave, gone]);
                }
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    _add(win) {
        if (!win || win.get_client_type() !== Meta.WindowClientType.WAYLAND)
            return;
        const id = win.get_stable_sequence();
        if (this._windows.has(id))
            return;
        const changed = () => this._changed();
        const signals = ['notify::title', 'notify::minimized', 'notify::skip-taskbar',
            'notify::wm-class', 'notify::fullscreen', 'notify::demands-attention',
            'notify::maximized-horizontally', 'notify::maximized-vertically',
            'size-changed', 'position-changed', 'workspace-changed'].map(s => win.connect(s, changed));
        signals.push(win.connect('unmanaged', () => this._remove(id)));
        this._windows.set(id, {win, signals});
        this._changed();
    }

    _remove(id) {
        const {win, signals} = this._windows.get(id);
        for (const signal of signals)
            win.disconnect(signal);
        this._windows.delete(id);
        this._changed();
    }

    _send(method, args) {
        Gio.DBus.session.call(this._owner, path, iface, method, args, null,
            Gio.DBusCallFlags.NO_AUTO_START, 5000, null, null);
    }

    _changed() {
        if (!this._owner || this._pending)
            return;
        this._pending = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 30, () => {
            this._pending = 0;
            const rows = [];
            for (const [id, {win}] of this._windows) {
                if (visible(win)) {
                    const r = win.get_frame_rect();
                    rows.push({id, title: win.get_title() ?? '', app: appId(win),
                        pid: Math.max(0, win.get_pid()),
                        movable: win.allows_move(),
                        fit: win.allows_move() && win.allows_resize() && !win.is_fullscreen() &&
                            !(win.maximized_horizontally && win.maximized_vertically),
                        frame: [r.x, r.y, r.width, r.height],
                        maximized: win.maximized_horizontally && win.maximized_vertically,
                        fullscreen: win.is_fullscreen(), attention: win.demands_attention,
                        elsewhere: !win.located_on_workspace(global.workspace_manager.get_active_workspace()),
                        active: win === global.display.focus_window, minimized: win.minimized});
                }
            }
            this._send('Windows', new GLib.Variant('(s)', [JSON.stringify(rows)]));
            return GLib.SOURCE_REMOVE;
        });
    }

    _next() {
        const cancel = this._cancel;
        Gio.DBus.session.call(this._owner, path, iface, 'Next', null,
            new GLib.VariantType('(su)'), Gio.DBusCallFlags.NO_AUTO_START, 12000, cancel,
            (bus, result) => {
                if (cancel.is_cancelled())
                    return;
                let action, id;
                try {
                    [action, id] = bus.call_finish(result).deepUnpack();
                } catch {
                    this._detach();
                    return;
                }
                if (action === 'stop') {
                    this._detach();
                    return;
                }
                this._next();
                if (action === 'notifications') {
                    Main.panel.statusArea.dateMenu.menu.toggle();
                    return;
                }
                const win = this._windows.get(id)?.win;
                if (!win || !visible(win))
                    return;
                // A D-Bus reply is outside the pointer event. The event time
                // can be zero here, which Mutter rejects for its close ping.
                const time = global.get_current_time() || global.display.get_last_user_time();
                if (action === 'activate')
                    Main.activateWindow(win, time);
                else if (action === 'minimize' && win.can_minimize())
                    win.minimize();
                else if (action === 'close' && win.can_close())
                    win.delete(time);
                else if (action.startsWith('move:') && win.allows_move()) {
                    const [, x, y] = action.split(':').map(Number);
                    const target = Main.layoutManager.monitors.find(m =>
                        x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height);
                    if (target)
                        win.move_to_monitor(target.index);
                } else if (action === 'fit' && win.allows_move() && win.allows_resize() && !win.is_fullscreen()) {
                    const r = win.get_frame_rect();
                    const work = win.get_work_area_for_monitor(win.get_monitor());
                    const width = Math.min(work.width, r.width);
                    const height = Math.min(work.height, r.height);
                    const x = Math.min(Math.max(r.x, work.x), work.x + work.width - width);
                    const y = Math.min(Math.max(r.y, work.y), work.y + work.height - height);
                    win.move_resize_frame(true, x, y, width, height);
                }
            });
    }
}
