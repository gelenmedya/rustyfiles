# Native windows in the GNOME dock

RustyFiles uses XWayland for the dock on GNOME. You can launch programs, pin
favorites and manage X11 windows without installing anything. The optional
extension adds native Wayland windows to the same list. It was tested with
GNOME Shell 48.

The extension sends application IDs, window titles, frame coordinates,
window state and whether each window is on the current workspace to
`com.rustyfiles.LinuxDock` on the local session bus while the dock is running.
This lets the dock filter windows by workspace and hide on the screen
with a fullscreen window.
It handles requests from that bus name to activate, minimize or close a
window, move it to another monitor or fit it to its work area. The window
has to allow the operation.
It tells the dock when the pointer leaves an island or you press the
desktop background so a menu can close. These signals carry no pointer
coordinates.
The bell opens GNOME's notification list. Notification contents stay in GNOME.
Enable it only in a trusted session. It adds no global shortcuts or panel.

## Install for your account

From this directory, on GNOME Shell 48, run

```sh
gnome-extensions pack dock@rustyfiles
gnome-extensions install dock@rustyfiles.shell-extension.zip
```

Sign out and back in to let GNOME discover the extension. Enable it in
Extensions or run `gnome-extensions enable dock@rustyfiles`. In RustyFiles,
turn on the dock in Settings → Dock. The extension follows the dock across
restarts.

To disconnect the extension, run `gnome-extensions disable dock@rustyfiles`.
To remove it, run `gnome-extensions uninstall dock@rustyfiles`. The dock
remains usable with X11 applications.
