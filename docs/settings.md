# Where a new setting goes

For everyone who adds, moves or renames a setting, and for the AI tools that write the code. rustyfiles has hundreds of settings,
so each new one has to be where people will look for it.

**Think of the person, not the code.** They know what they want to change. They don't know which feature or file it belongs to.

## First: does it need a setting?

- If nearly everyone would want it, make it the behavior and leave out the switch.
- If a setting for the same thing exists, add a choice to it. Two switches that affect each other confuse people.
- If it is a new feature, it gets one switch, off by default. Its details go under that switch.

## Find its place

Ask these in order and stop at the first yes.

1. **Does it only matter while another setting is on?** Put it under that setting.
2. **Does it change one part of the window?** Put it with that part, even when it is a color or a size. The sidebar's icon size goes
   to Sidebar, not to Text and spacing.
3. **Does it change how everything looks?** Appearance.
4. **Does it change what you see in a list of files?** File list.
5. **Does it change what happens to files?** File actions.
6. **Is it a key or a mouse gesture?** Keyboard and mouse, unless it belongs to one feature. HyperSearch's shortcut is in
   HyperSearch.
7. **None of these?** Use the table.

| Category | What goes there | What doesn't |
| --- | --- | --- |
| Overview | Links to the settings people ask for most | New settings. Nothing has its home here. |
| Startup and Windows | Replacing File Explorer, starting with Windows, Open and Save windows | What a tab does when rustyfiles opens: Tabs and layout |
| Appearance | Themes and the theme store, colors, glass, fonts, animations | The look of one part, such as the Dock or the sidebar |
| Tabs and layout | Tabs, dual pane, toolbar, address bar, sidebar, Home | How files are shown in the list |
| File list | Columns, icons, thumbnails, sorting, selecting, folder sizes, tags | What a command does to a file |
| File actions | Right-click menu, copying, deleting, renaming, archives, which app opens a file | How a file looks in the list |
| Previews | The preview pane and DirectLook | Thumbnails: File list |
| Search | HyperSearch, searching in folders, folder aliases | Searching in one add-on |
| Keyboard and mouse | Shortcuts, scrolling, touchpad, the pointer | What a click in the file list does: File list |
| Dock and desktop | The Dock, Start, the tray, Alt+Tab, the desktop | Anything that works without the Dock or the desktop |
| Add-ons | The add-on store, each add-on's own settings, Ferry, the file organizer | Themes: Appearance |
| System | Language, tools, backup, permissions, performance, diagnostics | "It didn't fit anywhere else" |
| About and updates | Version, updates, help, privacy | Settings of a feature |

**One home.** A setting is drawn in one place. If people may look for it somewhere else too, add a link in
`settings_related.rs`. Don't draw it twice.

**No leftovers.** Don't add a pane called General, Advanced, Other or More. If a setting fits nowhere, say so in the issue and ask.

## How it looks

![Appearance: panes in two columns, with a preview at the top right](settings/page.png)

- **Use the shared parts** in `settings_panes.rs`. Don't draw a card, a border or a reset button of your own.
- **A row is** the name, an info button if it needs one, the reset arrow, and the control.
- **Most settings need no explanation.** If the name isn't clear, fix the name first. If it still needs explaining, put it behind
  the info button, in one or two sentences.

  ![Compact items with its explanation open](settings/info.png)

- **Warnings stay visible**: losing files, administrator rights, something sent over the network. Add the setting's name to
  `ALWAYS_SHOWN` in `settings_panes.rs`.
- **What is true right now stays visible too**: a version, a program that was found, a file that is missing. Use `say`.
- **Settings that depend on another one** are under it, and hidden while it is off. Search still finds them:

  ![Loop videos, found by search while DirectLook is off](settings/depends.png)

- **One switch for on and off, a list for choices.** Don't use two switches for three choices.
- **A wide control goes under its name**, not beside it. Use `wide_controls`.
- **A pane shows 12 settings at most**, not counting the ones under another setting. A test checks it. Nine older panes are longer.
  They may get shorter, never longer.
- **A new pane needs at least three settings.** With fewer, use a pane that exists. Split a long one by what people want to do.

## Adding one, step by step

1. Search Settings and `crates/rf-app/src/i18n_en.rs` for the same idea under another name.
2. Add the field and its default to `Settings` in `crates/rf-settings/src/lib.rs`.
3. Give it one place in `PLACEMENT` in `settings_spec.rs`: its page, and `Child` if it is under another setting.
4. Add its name to `LABELS` in the same file, so the reset and Changed can name it.
5. Draw it in the function of that page, next to the settings it belongs with, not at the end.
6. Add a link in `settings_related.rs` if people may look somewhere else.
7. Run `cargo test -p rf-app --lib settings`. It fails when a setting has no place or no English text.

## Moving or renaming a pane

- Change it in `SUBS` in `settings_nav.rs`. A new category also needs its address in `arg_of_cat`.
- Old links have to keep working. Add the old address to `MOVED`, and to the test that lists them.
- Start a pane folded if most people never open it.

A new category needs the maintainer's yes first. So does moving a setting that is already in a release.

## Check it before you send it

- Someone who never saw the feature can guess the category. Ask a friend: "Where would you look for this?"
- Search finds it by the words people use, not only by the feature's name.
- `rustyfiles.exe --settings=#field_name` opens it.
- It fits in a narrow window.
- The pull request says where the setting is and why, with a picture of it in its pane.

## Examples

| New setting | Where | Why |
| --- | --- | --- |
| Bigger icons in the sidebar | Tabs and layout > Sidebar | It changes one part of the window |
| Install a theme | Appearance > Theme store | People look for it next to themes, not add-ons |
| Play mark on video thumbnails | File list > Thumbnails, under Show thumbnails | It only matters while thumbnails are on |
| Ask before deleting | File actions > Delete and rename | It is about what happens to files |
| Shrink the Dock on hover | Dock and desktop > Look | It belongs to the Dock, though it is an animation |
| A shortcut that opens HyperSearch | Search > HyperSearch, with a link from Shortcuts everywhere | It belongs to one feature |
