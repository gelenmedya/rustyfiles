# gpui-pre-windows, vendored for rustyfiles

github.com/gelenmedya/gpui-pre-windows at 6b0249034d0258d2485fef610ac188eb83737ffd (rustyfiles' fork of GPUI's Windows layer, see
FORK.md), with one change:

- `src/direct_write.rs`, `layout_line_without_separators`: while the windows are laid out right to left (`gpui::layout_rtl`, from
  the vendored gpui-pre), a line whose first strong letter is right to left is laid out as a right-to-left DirectWrite paragraph,
  at exactly its own width, so its neutral characters ("(C:)", "rustyfiles", "…") stand where an Arabic, Hebrew or Persian reader
  expects them. `first_strong_is_rtl` at the end of the file decides.
