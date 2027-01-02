# `rf-lib`

`rf-lib` is the Rust `cdylib` / `staticlib` / `rlib` crate that exposes RustyFiles' core and Linux platform engine (`rf-core`, `rf-linux`, `rf-archive`, `rf-nearby`, `rf-convert`) over a panic-safe `extern "C"` ABI (`librf.so` / `librf.a`) with no GUI toolkit or GPUI dependency.

It is intended as a reusable foundation for native frontends (KDE/Qt6, GNOME/GTK4, CLI/TUI tools, or any language with C FFI). On non-Linux targets it compiles as an empty stub so workspace builds on Windows and macOS pull zero Linux-only dependencies.

## Building & Testing

```bash
# Run C ABI integration tests
scripts/cargo-guard.sh test -p rf-lib

# Build debug shared & static libraries (target/debug/librf.so, librf.a)
scripts/cargo-guard.sh build -p rf-lib

# Build release shared & static libraries (target/release/librf.so, librf.a)
scripts/cargo-guard.sh build --release -p rf-lib
```

Public C11/C++17 header: `crates/rf-lib/include/rustyfiles.h`.

## ABI Conventions

- **Panic safety**: every `extern "C"` entry point runs inside `std::panic::catch_unwind` and maps panics to `RfStatus::Panic` (`-98`).
- **Errors**: fallible functions return `RfStatus` (`0` = `Ok`, negative = error code) and store a UTF-8 diagnostic message in thread-local storage retrievable via `rf_last_error()`.
- **Versioning**: `rf_abi_version()` returns the numeric C ABI version (`RF_ABI_VERSION`); `rf_version()` returns the crate version string.
- **Memory**: owned `char*` strings returned by `rf_*` functions are freed with `rf_string_free()`; pixel buffers returned via `RfThumbnail` are freed with `rf_thumbnail_free()`; opaque handles (`RfFolder`, `RfDirWatch`, `RfDiskScan`, `RfDupScan`, `RfFerry`) have matching `*_free()` destructors.
- **Threading**: blocking operations (`rf_fileops_*`, `rf_search_run`, `rf_archive_*`, `rf_convert_*`, `rf_sftp_*`, `rf_thumbnail_generate*`) run on the calling thread and should be called off UI threads. Async handles (`rf_watch_dir`, `rf_diskscan_start`, `rf_dupscan_start`, `rf_ferry_start`) run on background threads; free the handle (`*_free`) before destroying any `user_data` passed to callbacks.
- **Data exchange**: hot-path folder listings stay in Rust (`RfFolder`) and are queried row-by-row (`rf_folder_get_item`), while structured/list payloads are UTF-8 JSON for ABI stability across languages and toolkits.

## Exported Modules (`src/`)

- `lib.rs` — ABI version, `RfStatus`, `rf_last_error`, `rf_string_free`, panic-safe FFI helpers
- `folder.rs` — `RfFolder` (open, reload, sort, live `namefilter`, hidden toggle, row access) and `RfDirWatch` (`inotify`)
- `fileops.rs` — copy, move, delete (Trash/permanent), rename, create folder/file, stat, folder size, MD5/SHA/CRC32 hashing, `xdg-open`, terminal launch, Open-With handlers, file lockers
- `places.rs` — drives & free space, XDG known folders, recent files, GVFS mounts, FreeDesktop Trash (`list`, `restore`, `delete`, `empty`, `info`), and Git repo/branch/status
- `search.rs` — parallel recursive search with streaming JSON batches and cancellation
- `archive.rs` — ZIP, 7z, TAR/ZST/GZ/XZ/BZ2, RAR, ISO/UDF listing, smart/custom extraction, compression, passwords, entry deletion
- `rename.rs` — batch rename preview (machine-readable error codes) and cycle/swap-safe rename planning
- `diskusage.rs` — async `RfDiskScan`, squarified treemap layout, and `RfDupScan` duplicate finder
- `ferry.rs` — `RfFerry` LAN file sharing (mDNS + QUIC/TLS 1.3) with event callback bridge
- `convert.rs` — picture, document, table, and text format conversion
- `sftp.rs` — pure-Rust SFTP listing, upload, download, rename, move, mkdir, delete
- `thumbnails.rs` — FreeDesktop-cached thumbnails as BGRA (`rf_thumbnail_generate`) or RGBA (`rf_thumbnail_generate_rgba`), plus `rf_thumbnail_supported` and MIME detection
