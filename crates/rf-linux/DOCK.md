# The Linux dock

Turn on **Settings → Dock → Dock** to start the dock now and at sign-in.
It starts off. Turning it off closes the dock and removes its own autostart
entry. Your usual desktop panel and file manager startup preference stay in place.

To try the dock once, run `rustyfiles --dock`. Right-click an empty part of
an island and choose **Exit** to close rustyfiles and the dock. Turn off
the switch in Settings to stop future starts.

## Using the dock

- Open Start for installed applications. Type a name and press Enter to launch it.
  Right-click an app or press Menu or Shift+F10 to see its pinning options
  and any actions from its desktop file. Use the arrows to select a command.
- Right-click an app to pin or unpin it. Click a running app to switch to
  its window or minimize it on desktops that support this. Enable window
  cycling in Dock settings to visit each window by clicking the same icon.
  Hover to choose or close a window. On X11 the preview can show live pictures when the
  server supports Composite and Render. Minimized windows and native
  Wayland windows have title cards. Turn on **App controls in window previews**
  to control playback when the app has one open window and one matching
  MPRIS player. The buttons work on title cards and live previews.
- Middle-click an app or choose **New window** from its menu. The dock
  uses the app's New Window action when its desktop entry has one. Otherwise
  it launches the app again, which can bring back the same window. You can
  also set middle-click to close a window.
- Apps marked `NoDisplay=true` stay out of Start. The dock still uses their
  desktop entries for running windows, icons, pins and launching another
  window. Without a matching entry it looks for an icon named after the
  Wayland app ID or X11 window class. An icon alone cannot launch an app.
- Drop files on an app to open them with it. The dock uses its desktop entry.
- On Plasma and X11 window managers that support **Show desktop**, double-click
  an empty part of the dock to show the desktop. Double-click again to return.
  You can also enable the **Show desktop** strip next to the clock.
- If a system monitor is installed, you can add its icon to the end of the
  apps island in Dock settings. Its window takes the same spot when open.
- Enable app badges to see unread counts from applications that send
  Unity LauncherEntry updates. This works independently of the tray.
- In **Start and search**, enter a city to see the weather on the main
  screen. The dock sends the city name to Open-Meteo and uses the returned
  coordinates to refresh the forecast. It never requests device location
  on Linux. Leave the city blank to make no weather requests.
- Click the clock for the calendar. Click the sound, network or battery
  indicator for the control centre. The available controls depend on your
  desktop. Sound uses PipeWire (`wpctl`) or PulseAudio (`pactl`). Brightness
  follows GNOME's laptop backlight or the displays reported by PowerDevil on
  Plasma 6. Turn off external monitor brightness in Dock settings to use only
  the built-in screen on Plasma.
- The control centre shows playing or paused MPRIS players. Click the player
  name to switch sources. The player decides which controls are available.
  For wired connections the dock uses NetworkManager. It can reconnect a
  device with a single suitable saved profile. Display, casting and screen
  capture shortcuts depend on the tools installed on your desktop.
- Turn on the tray to show applications that publish StatusNotifierItem
  icons. Right-click an icon for its menu. Use the arrow keys to move
  between items and submenus, Enter to choose and Escape to go back.
  Your desktop may show the same application in its own tray.
- Keep the groups separate, join Start to the apps or use a single bar
  across the screen. To use a bar, reserve space along the chosen edge
  and select a full-width backdrop. You can keep it visible or show it
  only when a window is maximized.
- Choose which monitors show the dock, its edge and whether maximized
  windows should leave room for it. When your desktop already has a panel
  at the bottom, try the right edge.
- You can keep pins, Start or the places on the main screen and show
  running apps on the screen with their window. Fullscreen windows hide
  the dock on their own screen. In Dock settings you can also choose
  when the dock gets smaller or hides and how quickly it reappears.

## Desktop shortcuts

You can bind these commands in the keyboard settings of your desktop.
Use the full path to the executable if it is outside your search path.
The dock leaves your desktop's key bindings alone.

| Command | Action |
| --- | --- |
| `rustyfiles --dock start` | Open or close Start. Type to search and press Enter to launch. |
| `rustyfiles --dock search` | Open Search. With separate Start and Search enabled, switch between the two without closing the panel. |
| `rustyfiles --dock controls` | Open or close the control centre. |
| `rustyfiles --dock calendar` | Open or close the calendar. |
| `rustyfiles --dock 1` through `rustyfiles --dock 9`, then `rustyfiles --dock 0` | Click one of the first ten apps on the main dock, skipping folders and dividers. |

These commands also start the dock when it is closed. They leave your
sign-in settings alone. Escape closes an open panel.

## Desktop support

| Session | Window list and placement |
| --- | --- |
| Plasma 6 on Wayland | Layer shell places the dock. A temporary KWin script reports windows, workspaces and monitor coordinates, including screens with different scales. |
| Sway | Layer shell places the dock. The dock uses Sway IPC for workspace, window and output information. |
| Other wlroots desktops | Placement needs layer shell. Listing and switching windows needs `wlr-foreign-toplevel-management`. |
| GNOME Shell 48 on Wayland | The dock uses XWayland. Install the [optional GNOME extension](gnome/README.md) to list and control native Wayland windows. |
| X11 | The dock uses RandR monitors and EWMH work areas. Choose an outer screen edge when reserving room between adjacent monitors would cover a neighbour. |

On Plasma, Sway, GNOME with the extension, and X11, you can limit the list
to the current workspace. Where the window manager permits it, use the
app menu to move a window to another screen or fit it to the work area.
On desktops with only the wlroots toplevel protocol the dock can see the
output and fullscreen state. Workspace filtering and detecting overlap
with ordinary windows require more information.

Sway has no minimized state. The optional scratchpad switch in Dock
settings lets you hide an active window by clicking its icon and bring it
back with another click. It starts off because restoring a window can
change its position in a tiled layout.

A desktop that exposes no window list can still launch pinned applications.
The dock stores its own pins in `dock-pins.json` in your rustyfiles settings
folder. It reads desktop favourites when first creating that file.

## Trying a separate copy

Run these commands from the folder containing the executable.

```sh
export RUSTYFILES_CONFIG_DIR="$(mktemp -d)"
export RUSTYFILES_MULTI_INSTANCE=1
./rustyfiles --dock
```

The separate copy has its own pins and control socket. Changing its Dock
switch leaves your normal autostart entries alone. In a second terminal
use the same two environment variables to open its settings with
`./rustyfiles --settings=dock/dock`.
