#![cfg(target_os = "linux")]

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rf::*;

fn temp_dir(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("librf-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

unsafe fn take_string(ptr: *mut c_char) -> String {
    assert!(!ptr.is_null(), "expected non-null string; last_error={:?}", unsafe {
        CStr::from_ptr(rf_last_error())
    });
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    unsafe { rf_string_free(ptr) };
    s
}

#[test]
fn version_and_error_handling_null_args() {
    unsafe {
        assert_eq!(rf_abi_version(), RF_ABI_VERSION);
        let v = CStr::from_ptr(rf_version()).to_str().unwrap();
        assert!(!v.is_empty());

        assert!(folder::rf_folder_open(std::ptr::null(), false).is_null());
        let err = CStr::from_ptr(rf_last_error()).to_str().unwrap();
        assert!(err.contains("null"), "unexpected error: {err}");

        assert_eq!(folder::rf_folder_len(std::ptr::null()), 0);
        assert_eq!(folder::rf_folder_total_len(std::ptr::null()), 0);
        assert_eq!(folder::rf_folder_index_of(std::ptr::null(), std::ptr::null()), -1);

        let mut out: *mut c_char = std::ptr::null_mut();
        let bad_json = CString::new("{not valid json").unwrap();
        assert_eq!(
            rename::rf_rename_preview_json(bad_json.as_ptr(), &mut out),
            RfStatus::InvalidJson as i32
        );
        assert!(out.is_null());

        // Freeing NULL handles must be safe no-ops
        rf_string_free(std::ptr::null_mut());
        folder::rf_folder_free(std::ptr::null_mut());
        folder::rf_watch_free(std::ptr::null_mut());
        diskusage::rf_diskscan_free(std::ptr::null_mut());
        diskusage::rf_dupscan_free(std::ptr::null_mut());
        ferry::rf_ferry_free(std::ptr::null_mut());
        thumbnails::rf_thumbnail_free(std::ptr::null_mut());
    }
}

#[test]
fn folder_listing_sorting_filtering_reload_and_watch() {
    let dir = temp_dir("folder");
    std::fs::write(dir.join("beta.txt"), b"hello world").unwrap();
    std::fs::write(dir.join("alpha.rs"), b"fn main() {}").unwrap();
    std::fs::write(dir.join(".secret"), b"hidden").unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();

    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();
    unsafe {
        let folder = folder::rf_folder_open(c_dir.as_ptr(), false);
        assert!(!folder.is_null());
        assert_eq!(folder::rf_folder_len(folder), 3);
        assert_eq!(folder::rf_folder_total_len(folder), 4);

        let p = take_string(folder::rf_folder_path(folder));
        assert_eq!(p, dir.to_str().unwrap());

        // dirs_first=true by default: "sub" is index 0
        let mut item = std::mem::zeroed::<folder::RfFileItem>();
        assert_eq!(folder::rf_folder_get_item(folder, 0, &mut item), RfStatus::Ok as i32);
        assert_eq!(CStr::from_ptr(item.name).to_str().unwrap(), "sub");
        assert!(item.is_dir);
        folder::rf_file_item_free_fields(&mut item);

        // Sort descending by name, dirs_first=false -> "sub", "beta.txt", "alpha.rs"
        assert_eq!(folder::rf_folder_sort(folder, 0, false, false), RfStatus::Ok as i32);
        let c_beta = CString::new("beta.txt").unwrap();
        assert_eq!(folder::rf_folder_index_of(folder, c_beta.as_ptr()), 1);

        // Show hidden -> 4 items
        assert_eq!(folder::rf_folder_set_show_hidden(folder, true), RfStatus::Ok as i32);
        assert_eq!(folder::rf_folder_len(folder), 4);

        // Filter by "ext:rs" -> 1 item ("alpha.rs")
        let q = CString::new("ext:rs").unwrap();
        assert_eq!(folder::rf_folder_set_filter(folder, q.as_ptr()), RfStatus::Ok as i32);
        assert_eq!(folder::rf_folder_len(folder), 1);

        let mut json_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(folder::rf_folder_get_item_json(folder, 0, &mut json_ptr), RfStatus::Ok as i32);
        let json = take_string(json_ptr);
        assert!(json.contains("\"name\":\"alpha.rs\""));

        // Clear filter and test reload after adding a file
        assert_eq!(folder::rf_folder_set_filter(folder, std::ptr::null()), RfStatus::Ok as i32);
        std::fs::write(dir.join("gamma.txt"), b"new").unwrap();
        assert_eq!(folder::rf_folder_reload(folder), RfStatus::Ok as i32);
        assert_eq!(folder::rf_folder_len(folder), 5);

        // Directory watcher fires on file creation
        static WATCH_FIRED: AtomicBool = AtomicBool::new(false);
        WATCH_FIRED.store(false, Ordering::SeqCst);
        extern "C" fn on_watch(_ud: *mut c_void) {
            WATCH_FIRED.store(true, Ordering::SeqCst);
        }
        let watch = folder::rf_watch_dir(c_dir.as_ptr(), 30, on_watch, std::ptr::null_mut());
        assert!(!watch.is_null());
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(dir.join("watched.txt"), b"ping").unwrap();
        for _ in 0..40 {
            if WATCH_FIRED.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(WATCH_FIRED.load(Ordering::SeqCst), "directory watcher did not fire");
        folder::rf_watch_free(watch);
        folder::rf_folder_free(folder);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fileops_copy_move_rename_delete_stat_size_hash() {
    let dir = temp_dir("fileops");
    let dst = dir.join("dest");
    std::fs::create_dir(&dst).unwrap();

    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();
    let c_dst = CString::new(dst.to_str().unwrap()).unwrap();
    unsafe {
        // new_folder & has_subfolder
        let nf = CString::new("sub1").unwrap();
        let mut out_path: *mut c_char = std::ptr::null_mut();
        assert_eq!(fileops::rf_fileops_new_folder(c_dir.as_ptr(), nf.as_ptr(), &mut out_path), RfStatus::Ok as i32);
        let created_dir = take_string(out_path);
        assert!(PathBuf::from(&created_dir).is_dir());

        let mut has_sub = false;
        assert_eq!(fileops::rf_fileops_has_subfolder(c_dir.as_ptr(), &mut has_sub), RfStatus::Ok as i32);
        assert!(has_sub);

        // new_text_file & unique_name
        let tf = CString::new("doc.txt").unwrap();
        assert_eq!(fileops::rf_fileops_new_text_file(c_dir.as_ptr(), tf.as_ptr(), &mut out_path), RfStatus::Ok as i32);
        let created_file = take_string(out_path);
        std::fs::write(&created_file, b"hello world").unwrap();

        let stem = CString::new("doc").unwrap();
        let ext = CString::new(".txt").unwrap();
        assert_eq!(
            fileops::rf_fileops_unique_name(c_dir.as_ptr(), stem.as_ptr(), ext.as_ptr(), &mut out_path),
            RfStatus::Ok as i32
        );
        let uniq = take_string(out_path);
        assert_ne!(uniq, created_file);

        // stat_json & hash_json & folder_size_json
        let c_file = CString::new(created_file.as_str()).unwrap();
        let mut json_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(fileops::rf_fileops_stat_json(c_file.as_ptr(), &mut json_ptr), RfStatus::Ok as i32);
        let stat_j = take_string(json_ptr);
        assert!(stat_j.contains("\"size\":11"));

        assert_eq!(
            fileops::rf_fileops_hash_json(c_file.as_ptr(), None, std::ptr::null_mut(), &mut json_ptr),
            RfStatus::Ok as i32
        );
        let hash_j = take_string(json_ptr);
        assert!(hash_j.contains("b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"));

        assert_eq!(fileops::rf_fileops_folder_size_json(c_dir.as_ptr(), &mut json_ptr), RfStatus::Ok as i32);
        let sz_j = take_string(json_ptr);
        assert!(sz_j.contains("\"bytes\":11"));

        // copy into dest
        let srcs = CString::new(serde_json::to_string(&vec![&created_file]).unwrap()).unwrap();
        assert_eq!(
            fileops::rf_fileops_transfer(false, srcs.as_ptr(), c_dst.as_ptr(), None, std::ptr::null_mut()),
            RfStatus::Ok as i32
        );
        let copied = dst.join("doc.txt");
        assert_eq!(std::fs::read(&copied).unwrap(), b"hello world");

        // rename copied file
        let c_copied = CString::new(copied.to_str().unwrap()).unwrap();
        let c_renamed = CString::new("doc_renamed.txt").unwrap();
        assert_eq!(fileops::rf_fileops_rename(c_copied.as_ptr(), c_renamed.as_ptr()), RfStatus::Ok as i32);
        let renamed_path = dst.join("doc_renamed.txt");
        assert!(renamed_path.is_file());

        // permanent delete
        let del_json = CString::new(serde_json::to_string(&vec![renamed_path.to_str().unwrap()]).unwrap()).unwrap();
        assert_eq!(
            fileops::rf_fileops_delete(del_json.as_ptr(), true, None, std::ptr::null_mut()),
            RfStatus::Ok as i32
        );
        assert!(!renamed_path.exists());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn places_drives_known_recent_trash_and_git() {
    unsafe {
        let mut json_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(places::rf_drives_list_json(&mut json_ptr), RfStatus::Ok as i32);
        let drives = take_string(json_ptr);
        assert!(drives.starts_with('['));

        let c_root = CString::new("/").unwrap();
        let (mut total, mut free) = (0u64, 0u64);
        assert_eq!(places::rf_drives_space(c_root.as_ptr(), &mut total, &mut free), RfStatus::Ok as i32);
        assert!(total > 0);

        assert_eq!(places::rf_known_folders_json(&mut json_ptr), RfStatus::Ok as i32);
        let known = take_string(json_ptr);
        assert!(known.starts_with('['));

        assert_eq!(places::rf_recent_list_json(10, &mut json_ptr), RfStatus::Ok as i32);
        let recent = take_string(json_ptr);
        assert!(recent.starts_with('['));

        assert_eq!(places::rf_gvfs_mounts_json(&mut json_ptr), RfStatus::Ok as i32);
        let gvfs = take_string(json_ptr);
        assert!(gvfs.starts_with('['));

        let (mut count, mut bytes) = (0u64, 0u64);
        assert_eq!(places::rf_trash_info(&mut count, &mut bytes), RfStatus::Ok as i32);

        // Git repo check on current workspace
        let manifest_dir = CString::new(env!("CARGO_MANIFEST_DIR")).unwrap();
        let mut repo_root_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(places::rf_git_repo_root(manifest_dir.as_ptr(), &mut repo_root_ptr), RfStatus::Ok as i32);
        let repo_root = take_string(repo_root_ptr);
        assert!(!repo_root.is_empty(), "expected git repo root");

        let c_repo = CString::new(repo_root).unwrap();
        assert_eq!(places::rf_git_status_json(c_repo.as_ptr(), &mut json_ptr), RfStatus::Ok as i32);
        let git_st = take_string(json_ptr);
        assert!(git_st.contains("\"branch\":"));

        assert_eq!(places::rf_git_branches_json(c_repo.as_ptr(), &mut json_ptr), RfStatus::Ok as i32);
        let git_br = take_string(json_ptr);
        assert!(git_br.starts_with('['));
    }
}

#[test]
fn recursive_search_streaming_and_stats() {
    let dir = temp_dir("search");
    std::fs::create_dir_all(dir.join("a/b")).unwrap();
    std::fs::write(dir.join("needle_one.txt"), b"1").unwrap();
    std::fs::write(dir.join("a/b/needle_two.rs"), b"2").unwrap();
    std::fs::write(dir.join("other.log"), b"3").unwrap();

    static HITS_COUNT: AtomicUsize = AtomicUsize::new(0);
    HITS_COUNT.store(0, Ordering::SeqCst);
    extern "C" fn on_batch(hits_json: *const c_char, _ud: *mut c_void) -> bool {
        let s = unsafe { CStr::from_ptr(hits_json) }.to_str().unwrap();
        let v: serde_json::Value = serde_json::from_str(s).unwrap();
        HITS_COUNT.fetch_add(v.as_array().unwrap().len(), Ordering::SeqCst);
        false
    }

    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();
    let c_pat = CString::new("needle*").unwrap();
    unsafe {
        let mut stats_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            search::rf_search_run(
                c_dir.as_ptr(),
                c_pat.as_ptr(),
                false,
                100,
                Some(on_batch),
                std::ptr::null_mut(),
                &mut stats_ptr,
            ),
            RfStatus::Ok as i32
        );
        let stats = take_string(stats_ptr);
        assert_eq!(HITS_COUNT.load(Ordering::SeqCst), 2);
        assert!(stats.contains("\"hits\":2"));
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn archive_compress_list_extract_and_delete_entry() {
    let dir = temp_dir("archive");
    let f1 = dir.join("note.txt");
    let f2 = dir.join("extra.txt");
    std::fs::write(&f1, b"rustyfiles archive test").unwrap();
    std::fs::write(&f2, b"delete me").unwrap();
    let zip_path = dir.join("out.zip");
    let extract_dir = dir.join("extracted");

    let sources_json = CString::new(
        serde_json::to_string(&vec![f1.to_str().unwrap(), f2.to_str().unwrap()]).unwrap(),
    )
    .unwrap();
    let c_zip = CString::new(zip_path.to_str().unwrap()).unwrap();
    let c_fmt = CString::new("zip").unwrap();
    let c_ext = CString::new(extract_dir.to_str().unwrap()).unwrap();

    unsafe {
        assert!(archive::rf_archive_is_supported(c_zip.as_ptr()));
        let mut stats: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            archive::rf_archive_compress(
                sources_json.as_ptr(),
                c_zip.as_ptr(),
                c_fmt.as_ptr(),
                5,
                std::ptr::null(),
                0,
                None,
                std::ptr::null_mut(),
                &mut stats,
            ),
            RfStatus::Ok as i32
        );
        let _ = take_string(stats);

        let mut needs_pw = true;
        assert_eq!(archive::rf_archive_needs_password(c_zip.as_ptr(), &mut needs_pw), RfStatus::Ok as i32);
        assert!(!needs_pw);

        // Delete extra.txt from zip
        let del_entries = CString::new(r#"["extra.txt"]"#).unwrap();
        assert_eq!(
            archive::rf_archive_delete_entries(c_zip.as_ptr(), del_entries.as_ptr(), std::ptr::null()),
            RfStatus::Ok as i32
        );

        let mut list_json: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            archive::rf_archive_list_json(c_zip.as_ptr(), std::ptr::null(), &mut list_json),
            RfStatus::Ok as i32
        );
        let listing = take_string(list_json);
        assert!(listing.contains("note.txt"));
        assert!(!listing.contains("extra.txt"));

        let mut ex_stats: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            archive::rf_archive_extract(
                c_zip.as_ptr(),
                c_ext.as_ptr(),
                false,
                std::ptr::null(),
                std::ptr::null(),
                None,
                std::ptr::null_mut(),
                &mut ex_stats,
            ),
            RfStatus::Ok as i32
        );
        let _ = take_string(ex_stats);
        assert_eq!(std::fs::read(extract_dir.join("note.txt")).unwrap(), b"rustyfiles archive test");
        assert!(!extract_dir.join("extra.txt").exists());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rename_modes_and_swap_plan() {
    let req_pattern = CString::new(
        r#"{"items":[{"name":"b.jpg"},{"name":"a.jpg"}],"mode":{"type":"pattern","pattern":"Trip {n:02}","start":1,"step":1},"include_ext":false,"existing":[]}"#,
    )
    .unwrap();
    let req_case = CString::new(
        r#"{"items":[{"name":"hello world.txt"}],"mode":{"type":"case","kind":"upper"},"include_ext":false,"existing":[]}"#,
    )
    .unwrap();
    let pairs = CString::new(r#"[{"from":"a.jpg","to":"b.jpg"},{"from":"b.jpg","to":"a.jpg"}]"#).unwrap();

    unsafe {
        let mut out: *mut c_char = std::ptr::null_mut();
        assert_eq!(rename::rf_rename_preview_json(req_pattern.as_ptr(), &mut out), RfStatus::Ok as i32);
        let preview = take_string(out);
        assert!(preview.contains("Trip 01.jpg") && preview.contains("Trip 02.jpg"));

        assert_eq!(rename::rf_rename_preview_json(req_case.as_ptr(), &mut out), RfStatus::Ok as i32);
        let upper = take_string(out);
        assert!(upper.contains("HELLO WORLD.txt"));

        let mut plan_out: *mut c_char = std::ptr::null_mut();
        assert_eq!(rename::rf_rename_plan_json(pairs.as_ptr(), &mut plan_out), RfStatus::Ok as i32);
        let plan = take_string(plan_out);
        assert!(plan.contains(".rf-rename-"));
    }
}

#[test]
fn diskscan_treemap_and_dupscan() {
    let dir = temp_dir("diskscan");
    let payload = vec![42u8; 4096];
    std::fs::write(dir.join("dup_a.bin"), &payload).unwrap();
    std::fs::write(dir.join("dup_b.bin"), &payload).unwrap();
    std::fs::write(dir.join("unique.bin"), vec![7u8; 512]).unwrap();
    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();

    unsafe {
        let scan = diskusage::rf_diskscan_start(c_dir.as_ptr());
        assert!(!scan.is_null());
        let mut done = false;
        for _ in 0..200 {
            let (mut entries, mut bytes) = (0u64, 0u64);
            if diskusage::rf_diskscan_poll(scan, &mut entries, &mut bytes) {
                done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(done);

        let mut children: *mut c_char = std::ptr::null_mut();
        assert_eq!(diskusage::rf_diskscan_children_json(scan, 0, false, &mut children), RfStatus::Ok as i32);
        let cj = take_string(children);
        assert!(cj.contains("dup_a.bin"));

        let mut rects: *mut c_char = std::ptr::null_mut();
        assert_eq!(diskusage::rf_diskscan_treemap_json(scan, 0, false, 800.0, 600.0, &mut rects), RfStatus::Ok as i32);
        let rj = take_string(rects);
        assert!(rj.contains("\"w\":"));

        // Duplicate scan
        let dups = diskusage::rf_dupscan_start(scan, 0, 1);
        assert!(!dups.is_null());
        let mut dup_done = false;
        for _ in 0..200 {
            if diskusage::rf_dupscan_is_done(dups) {
                dup_done = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dup_done);

        let mut dup_json: *mut c_char = std::ptr::null_mut();
        assert_eq!(diskusage::rf_dupscan_results_json(dups, &mut dup_json), RfStatus::Ok as i32);
        let dj = take_string(dup_json);
        assert!(dj.contains("dup_a.bin") && dj.contains("dup_b.bin"));
        assert!(dj.contains("\"reclaimable_bytes\":4096"));

        diskusage::rf_dupscan_free(dups);
        diskusage::rf_diskscan_free(scan);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn convert_picture_table_text_and_thumbnails() {
    let dir = temp_dir("convert_thumb");
    // 1. Create a small 8x8 PNG for picture conversion + thumbnail generation
    let png_path = dir.join("sample.png");
    let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 128, 255]));
    img.save(&png_path).unwrap();

    let md_path = dir.join("hello.md");
    std::fs::write(&md_path, b"# Hello\n\nWorld\n").unwrap();

    let csv_path = dir.join("data.csv");
    std::fs::write(&csv_path, b"name,value\nalpha,1\nbeta,2\n").unwrap();

    let c_png = CString::new(png_path.to_str().unwrap()).unwrap();
    let c_webp = CString::new("webp").unwrap();
    let c_md = CString::new(md_path.to_str().unwrap()).unwrap();
    let c_html = CString::new("html").unwrap();
    let c_csv = CString::new(csv_path.to_str().unwrap()).unwrap();
    let c_json = CString::new("json").unwrap();

    unsafe {
        // Picture convert PNG -> WebP
        let mut out_path: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            convert::rf_convert_picture(c_png.as_ptr(), c_webp.as_ptr(), std::ptr::null(), &mut out_path),
            RfStatus::Ok as i32
        );
        let webp_file = take_string(out_path);
        assert!(PathBuf::from(&webp_file).is_file());

        // Text convert MD -> HTML
        assert_eq!(convert::rf_convert_text(c_md.as_ptr(), c_html.as_ptr(), &mut out_path), RfStatus::Ok as i32);
        let html_file = take_string(out_path);
        assert!(PathBuf::from(&html_file).is_file());

        // Table convert CSV -> JSON
        let mut table_out: *mut c_char = std::ptr::null_mut();
        assert_eq!(convert::rf_convert_table(c_csv.as_ptr(), c_json.as_ptr(), &mut table_out), RfStatus::Ok as i32);
        let tj = take_string(table_out);
        assert!(tj.contains(".json"));

        // Thumbnails: decodable, supported, mime, BGRA (Qt/Cairo) and RGBA (GTK4/OpenGL) buffers
        assert!(thumbnails::rf_thumbnail_decodable(c_png.as_ptr()));
        assert!(thumbnails::rf_thumbnail_supported(c_png.as_ptr()));
        let mut mime_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(thumbnails::rf_thumbnail_mime(c_png.as_ptr(), &mut mime_ptr), RfStatus::Ok as i32);
        assert_eq!(take_string(mime_ptr), "image/png");

        let mut thumb = std::mem::zeroed::<thumbnails::RfThumbnail>();
        assert_eq!(thumbnails::rf_thumbnail_generate(c_png.as_ptr(), 64, &mut thumb), RfStatus::Ok as i32);
        assert_eq!(thumb.width, 8);
        assert_eq!(thumb.height, 8);
        assert_eq!(thumb.len, 8 * 8 * 4);
        assert!(!thumb.data.is_null());
        // Verify BGRA order: RGBA (255, 0, 128, 255) -> BGRA (128, 0, 255, 255)
        let px = std::slice::from_raw_parts(thumb.data, 4);
        assert_eq!(px, &[128, 0, 255, 255]);
        thumbnails::rf_thumbnail_free(&mut thumb);
        assert!(thumb.data.is_null());

        // Verify RGBA order for GTK4/OpenGL: (255, 0, 128, 255)
        assert_eq!(thumbnails::rf_thumbnail_generate_rgba(c_png.as_ptr(), 64, &mut thumb), RfStatus::Ok as i32);
        assert_eq!(std::slice::from_raw_parts(thumb.data, 4), &[255, 0, 128, 255]);
        thumbnails::rf_thumbnail_free(&mut thumb);
        assert!(thumb.data.is_null());
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ferry_local_only_lifecycle() {
    let dir = temp_dir("ferry");
    let state_dir = dir.join("state");
    let inbox = dir.join("inbox");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::create_dir_all(&inbox).unwrap();

    let cfg = serde_json::json!({
        "name": "KDE Test Device",
        "os": "linux",
        "state_dir": state_dir.to_str().unwrap(),
        "inbox": inbox.to_str().unwrap(),
        "auto_accept_trusted": false,
        "port": 0,
        "discovery": false,
        "everyone_minutes": 5,
        "local_only": true
    });
    let c_cfg = CString::new(cfg.to_string()).unwrap();

    unsafe {
        let f = ferry::rf_ferry_start(c_cfg.as_ptr(), None, std::ptr::null_mut());
        assert!(!f.is_null(), "ferry start failed: {:?}", CStr::from_ptr(rf_last_error()));

        let id = take_string(ferry::rf_ferry_id(f));
        assert!(!id.is_empty());
        assert!(ferry::rf_ferry_port(f) > 0);

        let vis = CString::new("trusted").unwrap();
        assert_eq!(ferry::rf_ferry_set_visibility(f, vis.as_ptr()), RfStatus::Ok as i32);

        let mut peers_ptr: *mut c_char = std::ptr::null_mut();
        assert_eq!(ferry::rf_ferry_peers_json(f, &mut peers_ptr), RfStatus::Ok as i32);
        let peers = take_string(peers_ptr);
        assert_eq!(peers, "[]");

        ferry::rf_ferry_free(f);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sftp_url_detection() {
    let sftp_url = CString::new("sftp://alice@example.com/home/alice").unwrap();
    let local_path = CString::new("/home/alice").unwrap();
    unsafe {
        assert!(sftp::rf_sftp_is_url(sftp_url.as_ptr()));
        assert!(!sftp::rf_sftp_is_url(local_path.as_ptr()));
    }
}

#[test]
fn error_codes_nonexistent_oob_and_rename_collision() {
    let dir = temp_dir("errors");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    std::fs::write(&a, b"alpha").unwrap();
    std::fs::write(&b, b"beta").unwrap();

    let missing = CString::new(dir.join("does_not_exist").to_str().unwrap()).unwrap();
    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();
    let c_a = CString::new(a.to_str().unwrap()).unwrap();
    let c_b_name = CString::new("b.txt").unwrap();

    unsafe {
        assert!(folder::rf_folder_open(missing.as_ptr(), false).is_null());
        let err = CStr::from_ptr(rf_last_error()).to_str().unwrap();
        assert!(!err.is_empty());

        let folder = folder::rf_folder_open(c_dir.as_ptr(), false);
        assert!(!folder.is_null());
        let mut item = std::mem::zeroed::<folder::RfFileItem>();
        assert_eq!(folder::rf_folder_get_item(folder, 99, &mut item), RfStatus::NotFound as i32);
        folder::rf_folder_free(folder);

        // Rename onto an existing file must fail with AlreadyExists and keep both intact
        assert_eq!(
            fileops::rf_fileops_rename(c_a.as_ptr(), c_b_name.as_ptr()),
            RfStatus::AlreadyExists as i32
        );
        assert_eq!(std::fs::read(&a).unwrap(), b"alpha");
        assert_eq!(std::fs::read(&b).unwrap(), b"beta");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn archive_password_errors_and_smart_extract() {
    let dir = temp_dir("archive_pw");
    let src = dir.join("secret.txt");
    std::fs::write(&src, b"top secret payload").unwrap();
    let zip_path = dir.join("locked.zip");
    let extract_dir = dir.join("out");

    let sources_json = CString::new(serde_json::to_string(&vec![src.to_str().unwrap()]).unwrap()).unwrap();
    let c_zip = CString::new(zip_path.to_str().unwrap()).unwrap();
    let c_fmt = CString::new("zip").unwrap();
    let c_pw = CString::new("correct-horse").unwrap();
    let c_wrong = CString::new("wrong-pass").unwrap();
    let c_out = CString::new(extract_dir.to_str().unwrap()).unwrap();

    unsafe {
        assert_eq!(
            archive::rf_archive_compress(
                sources_json.as_ptr(),
                c_zip.as_ptr(),
                c_fmt.as_ptr(),
                5,
                c_pw.as_ptr(),
                0,
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            RfStatus::Ok as i32
        );

        let mut needs_pw = false;
        assert_eq!(archive::rf_archive_needs_password(c_zip.as_ptr(), &mut needs_pw), RfStatus::Ok as i32);
        assert!(needs_pw);

        // Missing password -> PasswordRequired
        assert_eq!(
            archive::rf_archive_extract(
                c_zip.as_ptr(),
                c_out.as_ptr(),
                true,
                std::ptr::null(),
                std::ptr::null(),
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            RfStatus::PasswordRequired as i32
        );

        // Wrong password -> PasswordWrong
        assert_eq!(
            archive::rf_archive_extract(
                c_zip.as_ptr(),
                c_out.as_ptr(),
                true,
                c_wrong.as_ptr(),
                std::ptr::null(),
                None,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            RfStatus::PasswordWrong as i32
        );

        // Correct password with smart=true extracts cleanly
        let mut stats: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            archive::rf_archive_extract(
                c_zip.as_ptr(),
                c_out.as_ptr(),
                true,
                c_pw.as_ptr(),
                std::ptr::null(),
                None,
                std::ptr::null_mut(),
                &mut stats,
            ),
            RfStatus::Ok as i32
        );
        let st: serde_json::Value = serde_json::from_str(&take_string(stats)).unwrap();
        let dest = PathBuf::from(st["dest_dir"].as_str().unwrap());
        assert_eq!(std::fs::read(dest.join("secret.txt")).unwrap(), b"top secret payload");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancellation_callbacks_for_hash_and_search() {
    let dir = temp_dir("cancel");
    // 2 MiB file ensures hash progress callback fires at least once (1 MiB chunk)
    let big = dir.join("big.bin");
    std::fs::write(&big, vec![0xAAu8; 2 * 1024 * 1024]).unwrap();
    for i in 0..10 {
        std::fs::write(dir.join(format!("match_{i}.txt")), b"x").unwrap();
    }

    extern "C" fn cancel_progress(_done: u64, _total: u64, _ud: *mut c_void) -> bool {
        true
    }
    extern "C" fn cancel_search(_hits: *const c_char, _ud: *mut c_void) -> bool {
        true
    }

    let c_big = CString::new(big.to_str().unwrap()).unwrap();
    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();
    let c_pat = CString::new("match_").unwrap();

    unsafe {
        let mut hash_out: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            fileops::rf_fileops_hash_json(c_big.as_ptr(), Some(cancel_progress), std::ptr::null_mut(), &mut hash_out),
            RfStatus::Cancelled as i32
        );
        assert!(hash_out.is_null());

        let mut stats_out: *mut c_char = std::ptr::null_mut();
        assert_eq!(
            search::rf_search_run(
                c_dir.as_ptr(),
                c_pat.as_ptr(),
                false,
                1000,
                Some(cancel_search),
                std::ptr::null_mut(),
                &mut stats_out,
            ),
            RfStatus::Ok as i32
        );
        let stats: serde_json::Value = serde_json::from_str(&take_string(stats_out)).unwrap();
        assert_eq!(stats["cancelled"], true);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fileops_move_and_folder_sort_by_size_and_type() {
    let dir = temp_dir("move_sort");
    let sub = dir.join("moved_here");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(dir.join("small.txt"), b"12").unwrap();
    std::fs::write(dir.join("large.bin"), vec![0u8; 4096]).unwrap();
    std::fs::write(dir.join("medium.aaa"), vec![0u8; 512]).unwrap();

    let c_dir = CString::new(dir.to_str().unwrap()).unwrap();
    let c_sub = CString::new(sub.to_str().unwrap()).unwrap();

    unsafe {
        let folder = folder::rf_folder_open(c_dir.as_ptr(), false);
        assert!(!folder.is_null());

        // Sort by Size (col=3) descending, dirs_first=false -> large.bin first
        assert_eq!(folder::rf_folder_sort(folder, 3, false, false), RfStatus::Ok as i32);
        let mut item = std::mem::zeroed::<folder::RfFileItem>();
        assert_eq!(folder::rf_folder_get_item(folder, 0, &mut item), RfStatus::Ok as i32);
        assert_eq!(CStr::from_ptr(item.name).to_str().unwrap(), "large.bin");
        folder::rf_file_item_free_fields(&mut item);

        // Sort by Type (col=4) ascending, dirs_first=true -> "moved_here" (dir) then "medium.aaa" (.aaa)
        assert_eq!(folder::rf_folder_sort(folder, 4, true, true), RfStatus::Ok as i32);
        assert_eq!(folder::rf_folder_get_item(folder, 1, &mut item), RfStatus::Ok as i32);
        assert_eq!(CStr::from_ptr(item.name).to_str().unwrap(), "medium.aaa");
        folder::rf_file_item_free_fields(&mut item);
        folder::rf_folder_free(folder);

        // Move small.txt into moved_here
        let src = dir.join("small.txt");
        let srcs_json = CString::new(serde_json::to_string(&vec![src.to_str().unwrap()]).unwrap()).unwrap();
        assert_eq!(
            fileops::rf_fileops_transfer(true, srcs_json.as_ptr(), c_sub.as_ptr(), None, std::ptr::null_mut()),
            RfStatus::Ok as i32
        );
        assert!(!src.exists());
        assert_eq!(std::fs::read(sub.join("small.txt")).unwrap(), b"12");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn convert_document_md_to_docx_and_back_to_txt() {
    let dir = temp_dir("convert_doc");
    let md = dir.join("report.md");
    std::fs::write(&md, b"# Report\n\nRustyFiles C ABI document conversion test.\n").unwrap();

    let c_md = CString::new(md.to_str().unwrap()).unwrap();
    let c_docx = CString::new("docx").unwrap();
    let c_txt = CString::new("txt").unwrap();

    unsafe {
        let mut out_path: *mut c_char = std::ptr::null_mut();
        assert_eq!(convert::rf_convert_document(c_md.as_ptr(), c_docx.as_ptr(), &mut out_path), RfStatus::Ok as i32);
        let docx_file = PathBuf::from(take_string(out_path));
        assert!(docx_file.is_file() && std::fs::metadata(&docx_file).unwrap().len() > 0);

        let c_docx_path = CString::new(docx_file.to_str().unwrap()).unwrap();
        assert_eq!(convert::rf_convert_document(c_docx_path.as_ptr(), c_txt.as_ptr(), &mut out_path), RfStatus::Ok as i32);
        let txt_file = PathBuf::from(take_string(out_path));
        let txt = std::fs::read_to_string(&txt_file).unwrap();
        assert!(txt.contains("RustyFiles C ABI document conversion test."));
    }

    let _ = std::fs::remove_dir_all(&dir);
}
