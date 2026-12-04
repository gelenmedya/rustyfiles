# System-hidden items

Properties includes an independent System checkbox. The item context menu also
offers Set system and hidden attributes and Remove system and hidden attributes.
These shortcuts affect selected items only, never their descendants, and preserve
unrelated attribute bits. Attribute changes do not prevent deletion or modification.
Failures are reported; no elevation is requested automatically.

Right-click a folder's empty area and use Show system-hidden items to show these
items. Enabling it also enables hidden items; disabling it hides system-hidden
items while leaving the hidden-items preference unchanged. This is a saved view
preference, not a temporary reveal, and affects other browser panes as well.

Removing both attributes from an existing Windows-customized folder can also
disable its desktop.ini customization when no read-only attribute is present.
Use the independent Properties checkboxes when only one bit should change.
