# gpui-pre 0.3.11, vendored with a right-to-left layout

This is the `gpui-pre` crate 0.3.11 from crates.io (Apache-2.0), the version `gpui-kit` 0.9.0 asks for, used through
`[patch.crates-io]` in the workspace's Cargo.toml. Its examples, benchmarks and tests are left out (and their targets removed
from `Cargo.toml`): nothing of rustyfiles builds them.

The changes give GPUI a right-to-left layout, which the Hebrew interface turns on (`i18n::set`). With it off, nothing changes.

1. `src/gpui.rs`: `set_layout_rtl` and `layout_rtl`, one switch for the whole process.
2. `src/taffy.rs` (`layout_bounds`): with the switch on, every element is placed mirrored inside its parent
   (`x = parent width - x - width`). Taffy lays out left to right; the mirror is taken where the absolute bounds are made, so
   painting and hit testing both see the mirrored place, and a row's first child stands at its right edge.
3. `src/elements/text.rs` (`TextLayout::paint`): left-aligned text is drawn aligned right, right-aligned text left.
4. `src/text_system/line_layout.rs` (`rtl_wrapped_layout`): a wrapped text with Hebrew or Arabic letters in it is broken into
   lines at word boundaries by measured width, and each line is shaped on its own. The usual wrapping cuts one shaped line by
   glyph order and draws each piece from its first glyph's x; a right-to-left run's glyphs go right to left, so the pieces
   overlapped and ran out of their box.
5. `src/elements/uniform_list.rs` and `src/elements/list.rs` (`prepaint`): an item narrower than its list starts at the list's
   right edge. Items are laid out as roots of their own, so the mirror in (2) does not move them, and the Details rows stood at
   the left while their column headers stood at the right.

To move to a newer gpui-pre: copy the new crate here and make the same changes again (or drop this folder and the patch line
when GPUI lays out right to left on its own).
