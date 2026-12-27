# Organizing the interface

How to decide where something goes in rustyfiles and how to lay it out. For everyone who adds to the interface, and for the
AI tools that write the code. For settings, read [settings.md](settings.md) too.

**Start with what the person is trying to do.** Not with the feature, and not with where the code is.

## Where does it go?

| It is | Put it in |
| --- | --- |
| Something you do to a file or folder | The right-click menu. In the toolbar too, if people do it many times a day. |
| Something that changes how this folder is shown | The View menu |
| Something you go to: a folder, a drive, a tag | The sidebar |
| Facts about what is selected | The preview pane. One short fact can go in the status bar. |
| Something that takes a while | The place that already shows progress, with a way to cancel |
| Something you choose once and forget | Settings |
| Something you need next to your files while you work | A side panel |
| A question the program can't go on without | A dialog |

**One main place.** A command may also have a shortcut and a line in the command palette, under the same name. Don't add a third
and fourth button for it.

**Don't add a new area** when an existing one fits. Another bar or panel makes every other one harder to find.

## Show the least that works

- Show what most people need. Put the rest one click away: a fold, a menu, an info button.
- Leave out what does nothing now. Don't fill a screen with grey controls.
- If something people may look for is missing or off, say why in one line, with a button that fixes it.
- A new feature stays out of the way until somebody turns it on.

## Laying out a panel

1. **Title** at the top left. Actions for the whole panel at the top right, three at most. The rest go in a menu.
2. **Most used first.** Then group things by what they are for. Don't list them in the order they were added.
3. **Groups of three to eight.** Give each one a name that says what is in it. Split longer ones, and merge ones with one or two.
4. **Names on the left, controls on the right**, lined up, so people can scan down either side.
5. **Something that depends on another thing** goes under it, indented.
6. **A preview goes beside the controls** that change it, and changes right away.
7. **Two columns only when both fit.** In a narrow window the second goes under the first. Nothing gets cut off or overlaps.

Settings in a wide and a narrow window:

![Previews in two columns, with the preview beside the settings](ux/wide.png)

![Appearance in one column, with the categories as icons](ux/narrow.png)

Fold groups people rarely need, and remember what they opened while the program runs. Never fold away a warning.

## Making a change

- **Edit things in place.** Click a name to change it. Don't open a window for one field.
- **Apply right away.** No Save button for a setting.
- **Offer Undo instead of asking "Are you sure?"** Ask only when it can't be undone, and say what will be lost.
- **An add button adds it right away** and puts the cursor in its name.
- **Allow dragging** where people would try it: to reorder, move and pin. Give every drag another way too, such as a menu command.
- **Keep a menu of checkboxes open** while people tick them.

## Which control?

| The choice | Use |
| --- | --- |
| On or off | A switch |
| Two to four choices people want to compare | Buttons or picture cards |
| More choices, or a narrow place | A list |
| A range where the exact number doesn't matter | A slider, with the value beside it |
| An action | A button that names it: "Empty Recycle Bin", not "OK" |
| Extra help | An info button |

## Feedback

- Every click shows something at once. If the work takes longer, show that it started.
- Report a problem where it happened. Say what went wrong, then what to do.
- Use a notification only for something that finished or failed while the person was doing something else.
- An empty panel says what goes there and how to add the first one.

## The same everywhere

- One thing has one name, one icon and one shortcut in the whole program.
- Do what Windows does for keys, selecting and dragging, unless there is a good reason.
- Everything works with the keyboard too, and you can always see what is selected.
- Don't rely on color or a border alone. Themes can change colors and make borders see-through.
- Don't move something people already know without a good reason. If you do, leave a link in the old place.

## How it looks

- **Take colors from the theme** (`Palette`), never a fixed one. Try it with a light theme, a dark theme and a dark accent color.
- **The accent color is for what is on, selected or a link.** In Settings, take it from `accent_on`, so it stays readable.
- **Text sizes and icons come from the shared sets** (`typography`, the `L` icons). Don't add a size for one place.
- **Space separates groups, thin lines separate rows.** Don't put a box inside a box.
- **Line things up**: names with names, controls with controls, across every row of a panel.

![Appearance in a light theme](ux/light.png)

## Before you send it

1. Can someone who never saw it find it without help? Ask one person and watch where they look first.
2. Does it work in a narrow window, in the light and the dark theme, and with the keyboard?
3. What can you take away? Try it without each button and line of text.
4. Does the pull request say why it is there, with a picture?
