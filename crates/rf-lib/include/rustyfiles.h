/**
 * @file rustyfiles.h
 * @brief C11 / C++17 ABI header for librf (RustyFiles C ABI library for KDE, GNOME, CLI, and custom frontends).
 *
 * Conventions:
 * - All fallible functions return an `RfStatus` code (`RF_OK == 0`, negative on error).
 * - Call `rf_last_error()` on the same thread for a human-readable UTF-8 error message.
 * - Any `char*` returned via return value or `out_*` parameter must be freed with
 *   `rf_string_free()` (except `const char*` from `rf_version()` and `rf_last_error()`).
 * - Complex/list payloads use UTF-8 JSON for ABI stability across languages and toolkits.
 * - Hot-path folder browsing (`RfFolder`) keeps entries in Rust and fetches one row at a time
 *   for virtualized list/grid models (`QAbstractListModel`, `GListModel`, TUI tables, etc.).
 */

#ifndef RUSTYFILES_H
#define RUSTYFILES_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define RF_ABI_VERSION_MAJOR 0
#define RF_ABI_VERSION_MINOR 1
#define RF_ABI_VERSION_PATCH 0
#define RF_ABI_VERSION ((RF_ABI_VERSION_MAJOR * 10000) + (RF_ABI_VERSION_MINOR * 100) + RF_ABI_VERSION_PATCH)

#ifdef __cplusplus
extern "C" {
#endif

/* ========================================================================= */
/* Status & Core Lifecycle                                                   */
/* ========================================================================= */

typedef enum RfStatus {
    RF_OK = 0,
    RF_ERR_NULL_ARG = -1,
    RF_ERR_INVALID_UTF8 = -2,
    RF_ERR_NOT_FOUND = -3,
    RF_ERR_PERMISSION_DENIED = -4,
    RF_ERR_ALREADY_EXISTS = -5,
    RF_ERR_PASSWORD_REQUIRED = -6,
    RF_ERR_PASSWORD_WRONG = -7,
    RF_ERR_CANCELLED = -8,
    RF_ERR_INVALID_JSON = -9,
    RF_ERR_PANIC = -98,
    RF_ERR_OTHER = -99,
} RfStatus;

typedef enum RfSortColumn {
    RF_SORT_NAME = 0,
    RF_SORT_MODIFIED = 1,
    RF_SORT_CREATED = 2,
    RF_SORT_SIZE = 3,
    RF_SORT_TYPE = 4,
} RfSortColumn;

/** Returns numeric C ABI version (`RF_ABI_VERSION`). */
uint32_t rf_abi_version(void);

/** Returns static version string (do NOT free). */
const char *rf_version(void);

/** Returns last error message on this thread (do NOT free; valid until next rf_* call). */
const char *rf_last_error(void);

/** Frees any owned `char*` returned by this library. Safe with NULL. */
void rf_string_free(char *ptr);

/* ========================================================================= */
/* Folder Listing & Directory Watcher                                        */
/* ========================================================================= */

typedef struct RfFolder RfFolder;
typedef struct RfDirWatch RfDirWatch;

typedef struct RfFileItem {
    char *name;
    char *ext;
    bool is_dir;
    bool hidden;
    bool link;
    bool readonly;
    uint64_t size;
    int64_t modified_ms;
    int64_t created_ms;
} RfFileItem;

typedef void (*RfWatchCallback)(void *user_data);

RfFolder *rf_folder_open(const char *path, bool show_hidden);
void rf_folder_free(RfFolder *folder);
int32_t rf_folder_reload(RfFolder *folder);
char *rf_folder_path(const RfFolder *folder);
size_t rf_folder_len(const RfFolder *folder);
size_t rf_folder_total_len(const RfFolder *folder);
int32_t rf_folder_sort(RfFolder *folder, int32_t sort_column, bool ascending, bool dirs_first);
int32_t rf_folder_set_show_hidden(RfFolder *folder, bool show_hidden);
int32_t rf_folder_set_filter(RfFolder *folder, const char *query);
int32_t rf_folder_get_item(const RfFolder *folder, size_t index, RfFileItem *out);
void rf_file_item_free_fields(RfFileItem *item);
int32_t rf_folder_get_item_json(const RfFolder *folder, size_t index, char **out_json);
ptrdiff_t rf_folder_index_of(const RfFolder *folder, const char *name);

RfDirWatch *rf_watch_dir(const char *dir, uint64_t debounce_ms, RfWatchCallback callback, void *user_data);
void rf_watch_free(RfDirWatch *watch);

/* ========================================================================= */
/* File Operations, Hashing, Shell, Open-With, Lockers                       */
/* ========================================================================= */

typedef bool (*RfTransferCallback)(uint64_t done_bytes, uint64_t total_bytes, const char *current_item, void *user_data);
typedef bool (*RfProgressCallback)(uint64_t done, uint64_t total, void *user_data);

int32_t rf_fileops_transfer(bool is_move, const char *sources_json, const char *dest_dir, RfTransferCallback on_progress, void *user_data);
int32_t rf_fileops_delete(const char *paths_json, bool permanent, RfTransferCallback on_progress, void *user_data);
int32_t rf_fileops_rename(const char *path, const char *new_name);
int32_t rf_fileops_new_folder(const char *dir, const char *name, char **out_path);
int32_t rf_fileops_new_text_file(const char *dir, const char *name, char **out_path);
int32_t rf_fileops_unique_name(const char *dir, const char *stem, const char *ext, char **out_path);
int32_t rf_fileops_stat_json(const char *path, char **out_json);
int32_t rf_fileops_folder_size_json(const char *dir, char **out_json);
int32_t rf_fileops_hash_json(const char *path, RfProgressCallback on_progress, void *user_data, char **out_json);
int32_t rf_fileops_has_subfolder(const char *dir, bool *out_has);

int32_t rf_shell_open(const char *path);
int32_t rf_shell_open_terminal(const char *dir);

int32_t rf_openwith_handlers_json(const char *ext, char **out_json);
int32_t rf_openwith_invoke(const char *ext, const char *app_id, const char *paths_json);

int32_t rf_lockers_who_holds_json(const char *paths_json, char **out_json);

/* ========================================================================= */
/* Places: Drives, Known Folders, Recent, GVFS, Trash, Git                   */
/* ========================================================================= */

int32_t rf_drives_list_json(char **out_json);
int32_t rf_drives_space(const char *path, uint64_t *out_total, uint64_t *out_free);
int32_t rf_known_folders_json(char **out_json);
int32_t rf_recent_list_json(size_t limit, char **out_json);

int32_t rf_gvfs_mounts_json(char **out_json);
int32_t rf_gvfs_mount(const char *uri, uint64_t timeout_ms, char **out_path);
int32_t rf_gvfs_unmount(const char *dir, uint64_t timeout_ms);

int32_t rf_trash_list_json(char **out_json);
int32_t rf_trash_restore(const char *keys_json);
int32_t rf_trash_delete(const char *keys_json);
int32_t rf_trash_empty(void);
int32_t rf_trash_info(uint64_t *out_count, uint64_t *out_bytes);

int32_t rf_git_repo_root(const char *dir, char **out_root);
int32_t rf_git_branches_json(const char *repo_root, char **out_json);
int32_t rf_git_status_json(const char *repo_root, char **out_json);

/* ========================================================================= */
/* Recursive Search                                                          */
/* ========================================================================= */

typedef bool (*RfSearchBatchCallback)(const char *hits_json, void *user_data);

int32_t rf_search_run(
    const char *root,
    const char *pattern,
    bool include_hidden,
    size_t max_results,
    RfSearchBatchCallback on_batch,
    void *user_data,
    char **out_stats_json
);

/* ========================================================================= */
/* Archives (ZIP, 7z, TAR/ZST/GZ/XZ/BZ2, RAR, ISO/UDF)                       */
/* ========================================================================= */

typedef bool (*RfArchiveProgressCallback)(uint64_t done_bytes, uint64_t total_bytes, const char *current_entry, void *user_data);

bool rf_archive_is_supported(const char *path);
int32_t rf_archive_needs_password(const char *path, bool *out_needs);
int32_t rf_archive_list_json(const char *archive_path, const char *password, char **out_json);
int32_t rf_archive_extract(
    const char *archive_path,
    const char *dest_dir,
    bool smart,
    const char *password,
    const char *only_json,
    RfArchiveProgressCallback on_progress,
    void *user_data,
    char **out_stats_json
);
int32_t rf_archive_compress(
    const char *sources_json,
    const char *dest_archive,
    const char *format,
    uint32_t level,
    const char *password,
    uint64_t volume_size,
    RfArchiveProgressCallback on_progress,
    void *user_data,
    char **out_stats_json
);
int32_t rf_archive_delete_entries(const char *archive_path, const char *entry_paths_json, const char *password);

/* ========================================================================= */
/* Batch Rename                                                              */
/* ========================================================================= */

int32_t rf_rename_preview_json(const char *request_json, char **out_json);
int32_t rf_rename_plan_json(const char *pairs_json, char **out_json);

/* ========================================================================= */
/* Disk Usage Analyzer & Duplicate Finder                                    */
/* ========================================================================= */

typedef struct RfDiskScan RfDiskScan;
typedef struct RfDupScan RfDupScan;

RfDiskScan *rf_diskscan_start(const char *root);
void rf_diskscan_free(RfDiskScan *scan);
void rf_diskscan_cancel(const RfDiskScan *scan);
bool rf_diskscan_poll(const RfDiskScan *scan, uint64_t *out_entries, uint64_t *out_bytes);
int32_t rf_diskscan_children_json(const RfDiskScan *scan, uint32_t node_id, bool on_disk, char **out_json);
int32_t rf_diskscan_treemap_json(const RfDiskScan *scan, uint32_t node_id, bool on_disk, float width, float height, char **out_json);

RfDupScan *rf_dupscan_start(const RfDiskScan *disk_scan, uint32_t node_id, uint64_t min_bytes);
void rf_dupscan_free(RfDupScan *scan);
void rf_dupscan_cancel(const RfDupScan *scan);
bool rf_dupscan_is_done(const RfDupScan *scan);
int32_t rf_dupscan_results_json(const RfDupScan *scan, char **out_json);

/* ========================================================================= */
/* Ferry Nearby Sharing (mDNS + QUIC/TLS 1.3)                                */
/* ========================================================================= */

typedef struct RfFerry RfFerry;
typedef void (*RfFerryEventCallback)(const char *event_type, const char *payload_json, void *user_data);

RfFerry *rf_ferry_start(const char *config_json, RfFerryEventCallback on_event, void *user_data);
void rf_ferry_free(RfFerry *ferry);
char *rf_ferry_id(const RfFerry *ferry);
uint16_t rf_ferry_port(const RfFerry *ferry);
int32_t rf_ferry_set_visibility(const RfFerry *ferry, const char *visibility);
int32_t rf_ferry_peers_json(const RfFerry *ferry, char **out_json);
int32_t rf_ferry_send(const RfFerry *ferry, const char *peer_id, const char *paths_json, uint64_t *out_transfer_id);
int32_t rf_ferry_accept(const RfFerry *ferry, uint64_t offer_id, const char *dest_dir);
int32_t rf_ferry_reject(const RfFerry *ferry, uint64_t offer_id);
int32_t rf_ferry_cancel(const RfFerry *ferry, uint64_t transfer_id);
int32_t rf_ferry_pair(const RfFerry *ferry, const char *peer_id);
int32_t rf_ferry_confirm_pairing(const RfFerry *ferry, const char *peer_id, bool accept);
int32_t rf_ferry_forget(const RfFerry *ferry, const char *peer_id);

/* ========================================================================= */
/* File Converter (Pictures, Documents, Tables, Text)                        */
/* ========================================================================= */

int32_t rf_convert_targets_json(const char *paths_json, char **out_json);
int32_t rf_convert_picture(const char *source_path, const char *target_ext, const char *options_json, char **out_path);
int32_t rf_convert_document(const char *source_path, const char *target_ext, char **out_path);
int32_t rf_convert_table(const char *source_path, const char *target_ext, char **out_paths_json);
int32_t rf_convert_text(const char *source_path, const char *target_ext, char **out_path);

/* ========================================================================= */
/* SFTP Client                                                               */
/* ========================================================================= */

bool rf_sftp_is_url(const char *path);
int32_t rf_sftp_set_password(const char *target, const char *password);
int32_t rf_sftp_trust_host(const char *target, const char *fingerprint);
int32_t rf_sftp_list_json(const char *url, char **out_json);
int32_t rf_sftp_delete(const char *url, bool is_dir);
int32_t rf_sftp_rename(const char *url, const char *new_name);
int32_t rf_sftp_move_into(const char *urls_json, const char *dest_dir_url);
int32_t rf_sftp_make_dir(const char *dir_url, const char *name);
int32_t rf_sftp_download_into(const char *url, bool is_dir, const char *dest_dir, char **out_path);
int32_t rf_sftp_upload(const char *local_path, const char *dir_url);

/* ========================================================================= */
/* Thumbnails (BGRA for Qt/Cairo, RGBA for GTK4/OpenGL)                      */
/* ========================================================================= */

typedef struct RfThumbnail {
    uint32_t width;
    uint32_t height;
    uint8_t *data;
    size_t len;
} RfThumbnail;

int32_t rf_thumbnail_generate(const char *path, uint32_t max_side, RfThumbnail *out);
int32_t rf_thumbnail_generate_rgba(const char *path, uint32_t max_side, RfThumbnail *out);
void rf_thumbnail_free(RfThumbnail *thumb);
bool rf_thumbnail_decodable(const char *path);
bool rf_thumbnail_supported(const char *path);
int32_t rf_thumbnail_mime(const char *path, char **out_mime);

#ifdef __cplusplus
}
#endif

#endif /* RUSTYFILES_H */
