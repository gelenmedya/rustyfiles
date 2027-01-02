//! The part of the helper that talks to Windows: who the user is, whether this process has administrator rights, the scheduled task,
//! the pipe (both ends) and Windows' prompt. The rules it keeps are in the crate's comment.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Disable_DevNode, CM_Enable_DevNode, CM_Get_Device_IDW, CM_Get_Parent, CM_Locate_DevNodeW, CM_DISABLE_UI_NOT_OK, CM_LOCATE_DEVNODE_NORMAL, CR_ACCESS_DENIED,
    CR_NO_SUCH_DEVNODE, CR_SUCCESS, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows::Win32::Foundation::{CloseHandle, ERROR_BROKEN_PIPE, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FlushFileBuffers, GetDriveTypeW, GetVolumeInformationW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, ImpersonateNamedPipeClient, PIPE_READMODE_BYTE,
    PeekNamedPipe, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::IO::{CancelIoEx, DeviceIoControl};
use windows::Win32::System::Ioctl::{GUID_DEVINTERFACE_DISK, IOCTL_STORAGE_GET_DEVICE_NUMBER};
use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
    WaitForSingleObject,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{BSTR, HSTRING, PCWSTR, PWSTR, w};

use crate::{EXE_NAME, INSTALL_DIR_NAME, Request, exit, wire};

/// The string SID of the user this process runs as.
pub fn user_sid() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        // (whole u64s: the TOKEN_USER read from it holds a pointer, which a buffer of bytes need not be aligned for)
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        let ok = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len);
        let _ = CloseHandle(token);
        ok.ok()?;
        // SAFETY: the buffer holds the TOKEN_USER Windows just wrote.
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out.filter(|x| crate::valid_sid(x))
    }
}

/// Whether this process has administrator rights (an elevated token).
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut _), size_of::<TOKEN_ELEVATION>() as u32, &mut len);
        let _ = CloseHandle(token);
        ok.is_ok() && e.TokenIsElevated != 0
    }
}

/// `C:\Program Files`, asked of Windows. Not of the environment: a user can set its variables, and the task that runs with
/// administrator rights must never start a program from a folder the user can write to (reported privately).
fn program_files() -> PathBuf {
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: the string is Windows' own and is freed once copied.
    unsafe {
        let Ok(p) = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None) else { return PathBuf::from(r"C:\Program Files") };
        let path = p.to_string().ok().filter(|s| !s.is_empty());
        CoTaskMemFree(Some(p.0 as *const _));
        path.map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from)
    }
}

/// Where the task's copy of the helper lies.
pub fn installed_exe() -> PathBuf {
    program_files().join(INSTALL_DIR_NAME).join(EXE_NAME)
}

fn task_service() -> windows::core::Result<ITaskService> {
    unsafe {
        // (an apartment set up already by the caller is fine: the task service works in either)
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        s.Connect(&VARIANT::default(), &VARIANT::default(), &VARIANT::default(), &VARIANT::default())?;
        Ok(s)
    }
}

fn root_folder() -> windows::core::Result<ITaskFolder> {
    unsafe { task_service()?.GetFolder(&BSTR::from("\\")) }
}

/// Registers (or replaces) the user's task, running `exe serve`.
pub fn register_task(sid: &str, exe: &Path) -> windows::core::Result<()> {
    let xml = crate::task_xml(sid, &exe.to_string_lossy());
    let sddl = crate::task_sddl(sid);
    unsafe {
        root_folder()?.RegisterTask(
            &BSTR::from(crate::task_name(sid)),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &VARIANT::default(),
            &VARIANT::default(),
            TASK_LOGON_INTERACTIVE_TOKEN,
            &VARIANT::from(sddl.as_str()),
        )?;
    }
    Ok(())
}

/// Removes the user's task; one that is not there counts as removed.
pub fn delete_task(sid: &str) -> windows::core::Result<()> {
    match unsafe { root_folder()?.DeleteTask(&BSTR::from(crate::task_name(sid)), 0) } {
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(()),
        r => r,
    }
}

/// Whether the user's task is there (the user may read it: see `task_sddl`).
pub fn task_exists(sid: &str) -> bool {
    root_folder().and_then(|f| unsafe { f.GetTask(&BSTR::from(crate::task_name(sid))) }).is_ok()
}

/// Starts the user's task (no prompt: the task already has the rights).
pub fn run_task(sid: &str) -> windows::core::Result<()> {
    unsafe {
        let t = root_folder()?.GetTask(&BSTR::from(crate::task_name(sid)))?;
        t.Run(&VARIANT::default())?;
    }
    Ok(())
}

/// True when `img` is a helper executable (`rustyfiles-elevated.exe` or `rustyfiles-elevated.old-<pid>`) inside `dir`.
fn is_helper_image_in_dir(img: &Path, dir: &Path) -> bool {
    let Some(parent) = img.parent() else { return false };
    let Some(name) = img.file_name().and_then(|n| n.to_str()) else { return false };
    same_file(parent, dir) && name.to_ascii_lowercase().starts_with("rustyfiles-elevated")
}

/// Live image path of `process` (reflects renames such as `rustyfiles-elevated.old-<pid>`, unlike `std::env::current_exe()`).
fn process_image(process: HANDLE) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

/// Stops a running helper listening on `pipe_name` if its live image lies inside `helper_dir`.
fn stop_helper_on_pipe(pipe_name: &str, helper_dir: &Path) {
    let name = HSTRING::from(pipe_name);
    let mut h = unsafe {
        CreateFileW(
            &name,
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0),
            None,
        )
    };
    if let Err(ref e) = h
        && e.code() == ERROR_PIPE_BUSY.to_hresult()
    {
        let _ = unsafe { WaitNamedPipeW(&name, 200) };
        h = unsafe {
            CreateFileW(
                &name,
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0),
                None,
            )
        };
    }
    let Ok(pipe) = h else { return };
    let mut pid = 0u32;
    let ok = unsafe { GetNamedPipeServerProcessId(pipe, &mut pid) }.is_ok();
    let _ = unsafe { CloseHandle(pipe) };
    if !ok || pid == 0 || pid == std::process::id() {
        return;
    }
    let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, false, pid) }) else {
        return;
    };
    let is_ours = process_image(proc_h).is_some_and(|img| is_helper_image_in_dir(&img, helper_dir));
    if is_ours {
        let _ = unsafe { TerminateProcess(proc_h, exit::OK) };
        let _ = unsafe { WaitForSingleObject(proc_h, 2_000) };
    }
    let _ = unsafe { CloseHandle(proc_h) };
}

/// Stops this user's running helper instances on both pipes so updates and uninstalls never leave an orphaned `.old-<pid>` server.
fn stop_running_helpers(sid: &str, helper_dir: &Path) {
    stop_helper_on_pipe(&crate::pipe_name(sid), helper_dir);
    stop_helper_on_pipe(&crate::key_pipe_name(sid), helper_dir);
}

fn remove_stale_old_copies(helper_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(helper_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.starts_with("rustyfiles-elevated.old-") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `install --user <sid>`, run through Windows' prompt: copy this program into Program Files, register the task.
pub fn install(sid: &str) -> u32 {
    if !is_elevated() {
        return exit::NOT_ELEVATED;
    }
    let target = installed_exe();
    let copied = (|| -> std::io::Result<()> {
        let src = std::env::current_exe()?;
        if same_file(&src, &target) {
            return Ok(());
        }
        let dir = target.parent().expect("a folder");
        std::fs::create_dir_all(dir)?;
        // Stop this user's existing helper first so updating doesn't leave an orphaned `.old-<pid>` holding the pipes (`WrongServer`).
        stop_running_helpers(sid, dir);
        remove_stale_old_copies(dir);
        // A copy that is still running (e.g. busy serving a scan or another user) can't be overwritten but can be renamed aside.
        if target.exists() && std::fs::remove_file(&target).is_err() {
            let aside = target.with_extension(format!("old-{}", std::process::id()));
            std::fs::rename(&target, &aside)?;
            delete_at_reboot(&aside);
        }
        std::fs::copy(&src, &target)?;
        Ok(())
    })();
    if copied.is_err() {
        return exit::FAILED;
    }
    match register_task(sid, &target) {
        Ok(()) => exit::OK,
        Err(_) => exit::FAILED,
    }
}

/// `uninstall --user <sid>`, run through Windows' prompt: remove the task and the Program Files copy.
pub fn uninstall(sid: &str) -> u32 {
    if !is_elevated() {
        return exit::NOT_ELEVATED;
    }
    let task = delete_task(sid);
    let exe = installed_exe();
    let dir = exe.parent().expect("a folder");
    stop_running_helpers(sid, dir);
    // (another user of the machine may still use the copy: it stays while any task of the helper is left)
    let others = other_tasks_left();
    if !others && exe.exists() && std::fs::remove_file(&exe).is_err() {
        // serving right now: it exits by itself within a minute; gone at the next start of Windows at the latest
        delete_at_reboot(&exe);
    }
    if !others {
        remove_stale_old_copies(dir);
        let _ = std::fs::remove_dir(dir);
    }
    if task.is_ok() { exit::OK } else { exit::FAILED }
}

/// Whether another user's helper task is still registered.
fn other_tasks_left() -> bool {
    let Ok(folder) = root_folder() else { return true };
    let Ok(tasks) = (unsafe { folder.GetTasks(0) }) else { return true };
    let n = unsafe { tasks.Count() }.unwrap_or(0);
    (1..=n).any(|i| {
        unsafe { tasks.get_Item(&VARIANT::from(i)) }
            .and_then(|t| unsafe { t.Name() })
            .is_ok_and(|name| name.to_string().starts_with("rustyfiles helper "))
    })
}

fn delete_at_reboot(p: &Path) {
    let _ = unsafe { MoveFileExW(&HSTRING::from(p.as_os_str()), None, MOVEFILE_DELAY_UNTIL_REBOOT) };
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// The security descriptor of an SDDL string, freed with the guard.
struct Sd(PSECURITY_DESCRIPTOR);

impl Sd {
    fn new(sddl: &str) -> Option<Sd> {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None) }.ok()?;
        Some(Sd(sd))
    }
}

impl Drop for Sd {
    fn drop(&mut self) {
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

fn read_line(h: HANDLE) -> Option<String> {
    let mut out = Vec::new();
    let mut b = [0u8; 512];
    while out.len() < 65536 {
        let mut n = 0u32;
        unsafe { ReadFile(h, Some(&mut b), Some(&mut n), None) }.ok()?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[..n as usize]);
        if out.contains(&b'\n') {
            break;
        }
    }
    // (a line that did not end is a request cut in two, and half a request is not answered)
    let end = out.iter().position(|&c| c == b'\n')?;
    String::from_utf8(out[..end].to_vec()).ok()
}

fn write_line(h: HANDLE, s: &str) -> bool {
    let mut data = s.as_bytes().to_vec();
    data.push(b'\n');
    let mut n = 0u32;
    unsafe { WriteFile(h, Some(&data), Some(&mut n), None) }.is_ok() && n as usize == data.len()
}

/// A pipe handle as `Read` and `Write` (the framed answers of [`wire`] go through it). `stop` makes a read fail at once: the other
/// thread that sets it also calls `CancelIoEx`, which ends a read that is waiting.
struct PipeIo {
    h: HANDLE,
    stop: Option<Arc<AtomicBool>>,
}

impl std::io::Read for PipeIo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
            // (not ErrorKind::Interrupted: read_exact would try again)
            return Err(std::io::Error::other("stopped"));
        }
        let mut n = 0u32;
        match unsafe { ReadFile(self.h, Some(buf), Some(&mut n), None) } {
            Ok(()) => Ok(n as usize),
            // the other end closed: the end of the stream
            Err(e) if e.code() == ERROR_BROKEN_PIPE.to_hresult() => Ok(0),
            Err(e) => Err(e.into()),
        }
    }
}

impl std::io::Write for PipeIo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut n = 0u32;
        unsafe { WriteFile(self.h, Some(buf), Some(&mut n), None) }.map_err(std::io::Error::from)?;
        Ok(n as usize)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How long the helper reads a file table at the longest (the same drive took 38 s for 4.3 million entries on a hard disk; a
/// damaged or very slow one must not keep the helper busy for ever).
const MFT_TIME_LIMIT: Duration = Duration::from_secs(15 * 60);

/// Whether `letter:` is a fixed local drive with NTFS on it (the only thing `mft` reads: a network or removable drive, another
/// file system is refused here, whatever the app asked).
fn is_fixed_ntfs(letter: char) -> bool {
    if !letter.is_ascii_uppercase() {
        return false;
    }
    let root = HSTRING::from(format!("{letter}:\\"));
    // DRIVE_FIXED
    if unsafe { GetDriveTypeW(&root) } != 3 {
        return false;
    }
    let mut fs = [0u16; 32];
    unsafe { GetVolumeInformationW(&root, None, None, None, None, Some(&mut fs)) }.is_ok()
        && String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]) == "NTFS"
}

/// Answers `mft <letter>`: reads the volume's file table and streams the names back ([`wire`]). Never writes anything to disk.
/// While it reads, a watcher notices that the app closed its end of the pipe (or that the time limit passed) and stops the read.
/// A panic inside the reader is caught: it ends this answer, not the helper.
/// The token of the program at the other end of the pipe, as an identification token (the app connects with
/// `SECURITY_IDENTIFICATION`, enough to check an access for it, not to act as it). Closed with the guard.
struct ClientToken(HANDLE);

impl Drop for ClientToken {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn client_token(pipe: HANDLE) -> Option<ClientToken> {
    use windows::Win32::Security::RevertToSelf;
    use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
    unsafe {
        ImpersonateNamedPipeClient(pipe).ok()?;
        let mut token = HANDLE::default();
        let got = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token);
        // (back to the helper's own rights before anything else, whatever the token call did)
        let _ = RevertToSelf();
        got.ok()?;
        Some(ClientToken(token))
    }
}

/// The root folder of a volume, opened to ask files of it by their file ids, with the backup privilege on (so that reading a
/// descriptor is never refused by the descriptor itself). Closed with the guard.
struct VolumeRoot(HANDLE);

impl VolumeRoot {
    fn open(letter: char) -> Option<VolumeRoot> {
        use windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        enable_backup_privilege();
        let root = HSTRING::from(format!("{letter}:\\"));
        let h = unsafe {
            CreateFileW(&root, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, None)
        }
        .ok()?;
        Some(VolumeRoot(h))
    }

    /// The owner, group and access list of the file with id `file_id`, self-relative (as `AccessCheck` takes it).
    fn descriptor_of(&self, file_id: u64) -> Option<Vec<u8>> {
        use windows::Win32::Security::{DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetKernelObjectSecurity, OWNER_SECURITY_INFORMATION};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileIdType, OpenFileById, READ_CONTROL,
        };
        let id = FILE_ID_DESCRIPTOR { dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32, Type: FileIdType, Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: file_id as i64 } };
        let h = unsafe { OpenFileById(self.0, &id, READ_CONTROL.0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, None, FILE_FLAG_BACKUP_SEMANTICS) }.ok()?;
        let what = (OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION).0;
        let mut needed = 0u32;
        let _ = unsafe { GetKernelObjectSecurity(h, what, None, 0, &mut needed) };
        let mut sd = vec![0u8; needed as usize];
        let got = needed > 0
            && unsafe { GetKernelObjectSecurity(h, what, Some(PSECURITY_DESCRIPTOR(sd.as_mut_ptr() as *mut _)), needed, &mut needed) }.is_ok();
        let _ = unsafe { CloseHandle(h) };
        got.then_some(sd)
    }
}

impl Drop for VolumeRoot {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Turns on this process's backup privilege (an administrator's token has it, off): files are then opened for reading whatever their
/// access lists say, which is what reading every folder's descriptor needs.
fn enable_backup_privilege() {
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Security::{AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token).is_err() {
            return;
        }
        let mut luid = LUID::default();
        if LookupPrivilegeValueW(None, w!("SeBackupPrivilege"), &mut luid).is_ok() {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

/// Whether `token` may list a folder that has the self-relative security descriptor `sd`.
fn may_list(sd: &[u8], token: &ClientToken) -> bool {
    use windows::Win32::Security::{AccessCheck, GENERIC_MAPPING, IsValidSecurityDescriptor, PRIVILEGE_SET};
    use windows::Win32::Storage::FileSystem::{FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_LIST_DIRECTORY};
    let psd = PSECURITY_DESCRIPTOR(sd.as_ptr() as *mut _);
    if sd.len() < 20 || !unsafe { IsValidSecurityDescriptor(psd) }.as_bool() {
        return false;
    }
    let mapping = GENERIC_MAPPING { GenericRead: FILE_GENERIC_READ.0, GenericWrite: FILE_GENERIC_WRITE.0, GenericExecute: FILE_GENERIC_EXECUTE.0, GenericAll: FILE_ALL_ACCESS.0 };
    // (u64s, so that it is aligned for the PRIVILEGE_SET written into it)
    let mut privileges = [0u64; 32];
    let mut privileges_len = size_of_val(&privileges) as u32;
    let (mut granted, mut status) = (0u32, windows::core::BOOL(0));
    let checked = unsafe {
        AccessCheck(psd, token.0, FILE_LIST_DIRECTORY.0, &mapping, Some(privileges.as_mut_ptr() as *mut PRIVILEGE_SET), &mut privileges_len, &mut granted, &mut status)
    };
    checked.is_ok() && status.as_bool()
}

fn serve_mft(pipe: HANDLE, letter: char) {
    let out = PipeIo { h: pipe, stop: None };
    if !is_fixed_ntfs(letter) {
        let _ = wire::write_error(out, wire::code::NOT_NTFS);
        return;
    }
    // Only what the caller could list as itself goes out (see `listable_folders`): without its token, or without the volume's
    // security descriptors, nothing does (the app walks the folders instead).
    let Some(token) = client_token(pipe) else {
        let _ = wire::write_error(out, wire::code::READ_FAILED);
        return;
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let addr = pipe.0 as usize;
    let watcher = {
        let (cancel, done) = (cancel.clone(), done.clone());
        std::thread::spawn(move || {
            let started = Instant::now();
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(200));
                // a pipe whose client has gone fails a peek with a broken pipe
                let gone = unsafe { PeekNamedPipe(HANDLE(addr as *mut _), None, 0, None, None, None) }.is_err();
                if gone || started.elapsed() > MFT_TIME_LIMIT {
                    cancel.store(true, Ordering::Relaxed);
                }
            }
        })
    };
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::mft::read_volume(&format!("{letter}:"), &cancel)));
    done.store(true, Ordering::Relaxed);
    let _ = watcher.join();
    match read {
        Ok(Ok(table)) => {
            // one folder for each security descriptor: its descriptor is asked of Windows by the folder's file id
            let Some(volume) = VolumeRoot::open(letter) else {
                let _ = wire::write_error(out, wire::code::READ_FAILED);
                return;
            };
            let mut one_folder: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
            for &(record, id) in &table.dir_security {
                one_folder.entry(id).or_insert(record);
            }
            let shown = crate::listable_folders(&table, &mut |id| {
                one_folder.get(&id).and_then(|&record| volume.descriptor_of(table.file_id(record))).is_some_and(|sd| may_list(&sd, &token))
            });
            // (a write that fails: the app went away; nothing left to do)
            let _ = crate::send_table(&table, letter, &shown, out);
        }
        Ok(Err(_)) => {
            let code = if cancel.load(Ordering::Relaxed) { wire::code::CANCELLED } else { wire::code::READ_FAILED };
            let _ = wire::write_error(out, code);
        }
        Err(_) => {
            let _ = wire::write_error(out, wire::code::READ_FAILED);
        }
    }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(s: &str) -> Vec<u16> {
    wide(std::ffi::OsStr::new(s))
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn allowed_shortcut_roots() -> Vec<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_CommonStartMenu, FOLDERID_PublicDesktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    let mut roots = Vec::new();
    for id in [FOLDERID_CommonStartMenu, FOLDERID_PublicDesktop] {
        if let Ok(p) = unsafe { SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) } {
            let s = unsafe { p.to_string() }.ok();
            unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
            if let Some(s) = s {
                let raw = PathBuf::from(s);
                roots.push(std::fs::canonicalize(&raw).unwrap_or(raw));
            }
        }
    }
    roots
}

fn save_shortcut_com(path: &Path, d: &crate::ShortcutDetails) -> windows::core::Result<()> {
    use windows::Win32::Storage::FileSystem::WIN32_FIND_DATAW;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, IPersistFile, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkDataList, IShellLinkW, ShellLink};
    use windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD;
    use windows::core::{Interface, PCWSTR};

    const SLDF_RUNAS_USER: u32 = 0x2000;
    const SLGP_RAWPATH: u32 = 0x4;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        let w = wide(path.as_os_str());
        file.Load(PCWSTR(w.as_ptr()), STGM_READ)?;

        let mut buf = vec![0u16; 32768];
        let mut fd = WIN32_FIND_DATAW::default();
        let _ = link.GetPath(&mut buf, &mut fd, SLGP_RAWPATH);
        let old_target = from_wide(&buf);
        let mut args_buf = vec![0u16; 32768];
        let _ = link.GetArguments(&mut args_buf);
        let old_args = from_wide(&args_buf);
        let mut dir_buf = vec![0u16; 32768];
        let _ = link.GetWorkingDirectory(&mut dir_buf);
        let old_dir = from_wide(&dir_buf);
        let new_target = if d.target.is_empty() { old_target.clone() } else { d.target.clone() };
        // What a shortcut starts is a command line, and a shortcut shared by all users is started by every user (those in the common
        // Startup folder at every sign-in). The pipe takes requests from any program of this user, so a change of what it starts is
        // never made silently: this helper asks in its own window, which runs with administrator rights, so that no program of the
        // user can press its buttons (Windows keeps a lower program's input away from it). Reported privately.
        let mut icon_buf = vec![0u16; 32768];
        let mut old_index = 0i32;
        let _ = link.GetIconLocation(&mut icon_buf, &mut old_index);
        let old_icon = from_wide(&icon_buf);
        // An icon on another computer makes every user who sees the shortcut sign in there: not through this helper (reported
        // privately). One that is there already may stay.
        if d.icon != old_icon && crate::is_remote_path(&d.icon) {
            return Err(windows::core::Error::new(windows::Win32::Foundation::E_ACCESSDENIED, "an icon on another computer is not set through the helper"));
        }
        // (a hotkey starts the shortcut, for every user, without it being clicked: asked about too)
        let old_hotkey = link.GetHotkey().unwrap_or(0);
        if new_target != old_target || d.args != old_args || d.working_dir != old_dir || (d.hotkey != old_hotkey && d.hotkey != 0) {
            if !confirm_shortcut_change(path, &old_target, &old_args, &new_target, &d.args, &d.working_dir) {
                return Err(windows::core::Error::new(windows::Win32::Foundation::E_ACCESSDENIED, "the change was not confirmed"));
            }
        }
        if new_target != old_target {
            link.SetPath(PCWSTR(wide_str(&new_target).as_ptr()))?;
        }
        link.SetArguments(PCWSTR(wide_str(&d.args).as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(wide_str(&d.working_dir).as_ptr()))?;
        link.SetDescription(PCWSTR(wide_str(&d.comment).as_ptr()))?;
        link.SetShowCmd(SHOW_WINDOW_CMD(d.show))?;
        link.SetHotkey(d.hotkey)?;
        link.SetIconLocation(PCWSTR(wide_str(&d.icon).as_ptr()), d.icon_index)?;
        if let Ok(dl) = link.cast::<IShellLinkDataList>() {
            let flags = dl.GetFlags()?;
            // The pipe takes requests from any program of this user, so the elevated helper never makes a shortcut start as
            // administrator when it did not before: that would let such a program have a shortcut of every user run elevated. It may
            // keep the flag or take it off.
            if d.run_as_admin && flags & SLDF_RUNAS_USER == 0 {
                return Err(windows::core::Error::new(windows::Win32::Foundation::E_ACCESSDENIED, "run as administrator is not turned on through the helper"));
            }
            let want = if d.run_as_admin { flags | SLDF_RUNAS_USER } else { flags & !SLDF_RUNAS_USER };
            if want != flags {
                dl.SetFlags(want)?;
            }
        }
        file.Save(PCWSTR(w.as_ptr()), true)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogLang {
    English,
    Turkish,
    Russian,
    ChineseSimplified,
    ChineseTraditional,
}

/// Picks the built-in dialog language from Windows' UI language id (`GetUserDefaultUILanguage`), falling back to English.
/// The helper keeps its few confirmation strings inline rather than loading the main application's translation files.
fn dialog_lang(lang_id: u16) -> DialogLang {
    match lang_id & 0x3FF {
        0x1F => DialogLang::Turkish,
        0x19 => DialogLang::Russian,
        0x04 => match lang_id {
            // 0x0004 (zh-Hans), 0x0804 (zh-CN), 0x1004 (zh-SG)
            0x0004 | 0x0804 | 0x1004 => DialogLang::ChineseSimplified,
            // 0x0404 (zh-TW), 0x0C04 (zh-HK), 0x1404 (zh-MO), 0x7C04 (zh-Hant)
            _ => DialogLang::ChineseTraditional,
        },
        _ => DialogLang::English,
    }
}

/// Asks, in the helper's own window, whether a shortcut shared by all users may start something else from now on.
fn confirm_shortcut_change(path: &Path, old_target: &str, old_args: &str, target: &str, args: &str, dir: &str) -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO, MessageBoxW,
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let line = |t: &str, a: &str| if a.is_empty() { t.to_string() } else { format!("{t} {a}") };
    let (title, text) = match dialog_lang(unsafe { GetUserDefaultUILanguage() }) {
        DialogLang::Russian => (
            "rustyfiles — помощник администратора",
            format!(
                "Программа хочет изменить общий для всех пользователей ярлык \"{name}\".\n\nСейчас он запускает:\n{}\n\nТеперь будет запускать:\n{}\nРабочая папка: {dir}\n\nЭто изменение сделали вы? Если не уверены, нажмите «Нет».",
                line(old_target, old_args),
                line(target, args)
            ),
        ),
        DialogLang::Turkish => (
            "rustyfiles yönetici yardımcısı",
            format!(
                "Tüm kullanıcıların kısayolu \"{name}\" değiştirilmek isteniyor.\n\nŞimdi başlattığı:\n{}\n\nBundan sonra başlatacağı:\n{}\nÇalışma klasörü: {dir}\n\nBu değişikliği siz mi yaptınız? Emin değilseniz Hayır'a basın.",
                line(old_target, old_args),
                line(target, args)
            ),
        ),
        DialogLang::ChineseSimplified => (
            "rustyfiles 管理员辅助程序",
            format!(
                "某个程序正尝试更改所有用户共享的快捷方式“{name}”。\n\n当前目标：\n{}\n\n更改后的目标：\n{}\n起始位置：{dir}\n\n此操作是您发起的吗？如果不确定，请选择“否”。",
                line(old_target, old_args),
                line(target, args)
            ),
        ),
        DialogLang::ChineseTraditional => (
            "rustyfiles 系統管理員輔助程式",
            format!(
                "某個程式正嘗試變更所有使用者共用的捷徑「{name}」。\n\n目前的目標：\n{}\n\n變更後的目標：\n{}\n開始位置：{dir}\n\n這是您發起的操作嗎？如果不確定，請選擇「否」。",
                line(old_target, old_args),
                line(target, args)
            ),
        ),
        DialogLang::English => (
            "rustyfiles administrator helper",
            format!(
                "A program wants to change the shortcut \"{name}\", which all users share.\n\nIt starts now:\n{}\n\nIt would start from now on:\n{}\nStart in: {dir}\n\nDid you make this change? If you are not sure, choose No.",
                line(old_target, old_args),
                line(target, args)
            ),
        ),
    };
    let answer = unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND | MB_SYSTEMMODAL,
        )
    };
    answer == IDYES
}

/// The Public Desktop as Windows reports it, canonical.
fn public_desktop() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_PublicDesktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    let p = unsafe { SHGetKnownFolderPath(&FOLDERID_PublicDesktop, KF_FLAG_DEFAULT, None) }.ok()?;
    let s = unsafe { p.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    let raw = PathBuf::from(s?);
    Some(std::fs::canonicalize(&raw).unwrap_or(raw))
}

/// Asks, in the helper's own window, whether these items of the desktop every account shares may be deleted for good.
fn confirm_shared_delete(names: &[String]) -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO, MessageBoxW,
    };
    let list: String = names.iter().map(|n| format!("\n  {n}")).collect();
    let (title, text) = match dialog_lang(unsafe { GetUserDefaultUILanguage() }) {
        DialogLang::Russian => (
            "rustyfiles — помощник администратора",
            format!("Эти объекты с общего рабочего стола всех учётных записей будут удалены у всех и навсегда:\n{list}\n\nВы это запрашивали? Если не уверены, нажмите «Нет»."),
        ),
        DialogLang::Turkish => (
            "rustyfiles yönetici yardımcısı",
            format!("Bütün hesapların masaüstündeki şu öğeler herkes için kalıcı olarak silinecek:\n{list}\n\nBunu siz mi istediniz? Emin değilseniz Hayır'a basın."),
        ),
        DialogLang::ChineseSimplified => (
            "rustyfiles 管理员辅助程序",
            format!("将永久删除公共桌面上的以下项目，所有用户都将受到影响：\n{list}\n\n此操作是您发起的吗？如果不确定，请选择“否”。"),
        ),
        DialogLang::ChineseTraditional => (
            "rustyfiles 系統管理員輔助程式",
            format!("將永久刪除公用桌面上的下列項目，所有使用者都會受到影響：\n{list}\n\n這是您發起的操作嗎？如果不確定，請選擇「否」。"),
        ),
        DialogLang::English => (
            "rustyfiles administrator helper",
            format!("These items of the desktop every account shares will be deleted for everyone, for good:\n{list}\n\nDid you ask for this? If you are not sure, choose No."),
        ),
    };
    let answer = unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND | MB_SYSTEMMODAL)
    };
    answer == IDYES
}

/// `deleteshared`: every path must lie directly in the Public Desktop (by its text and by its folder on the disk), or nothing is done;
/// then the helper asks, and deletes what was named: a link as a link (what it points at stays), a folder with what is in it.
/// Answers `ok`, `declined`, `err refused` or `err <n> left`.
fn serve_delete_shared(pipe: HANDLE, paths: &[String]) {
    let Some(public) = public_desktop() else {
        write_line(pipe, "err refused");
        return;
    };
    let mut items = Vec::with_capacity(paths.len());
    for raw in paths {
        let p = PathBuf::from(raw);
        let parent_ok = p.parent().and_then(|d| std::fs::canonicalize(d).ok()).is_some_and(|d| crate::norm_win_path(&d) == crate::norm_win_path(&public));
        if !crate::is_direct_child_of(&p, &public) || !parent_ok || std::fs::symlink_metadata(&p).is_err() {
            write_line(pipe, "err refused");
            return;
        }
        items.push(p);
    }
    let names: Vec<String> = items.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
    // (every name is shown: what the question does not name is not deleted. Many are asked about in turns, all before the first goes)
    if !names.chunks(25).all(confirm_shared_delete) {
        write_line(pipe, "declined");
        return;
    }
    let left = items.iter().filter(|p| delete_item(p).is_err()).count();
    write_line(pipe, &if left == 0 { "ok".to_string() } else { format!("err {left} left") });
}

/// One item, never following a link: a link is removed as itself, a folder with what is in it, a file with its read-only mark taken off.
fn delete_item(p: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(p)?;
    if meta.file_type().is_symlink() {
        return std::fs::remove_dir(p).or_else(|_| std::fs::remove_file(p));
    }
    if meta.is_dir() {
        return std::fs::remove_dir_all(p);
    }
    let mut perms = meta.permissions();
    if perms.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(p, perms);
    }
    std::fs::remove_file(p)
}

fn serve_shortcut(pipe: HANDLE, req: &crate::ShortcutSave) {
    let raw = Path::new(&req.path);
    let ok_meta = std::fs::symlink_metadata(raw).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink());
    if !ok_meta {
        write_line(pipe, "err not a regular file");
        return;
    }
    let Ok(canon) = std::fs::canonicalize(raw) else {
        write_line(pipe, "err path not found");
        return;
    };
    if !crate::is_allowed_shortcut_path(&canon, &allowed_shortcut_roots()) {
        write_line(pipe, "err path outside common Start Menu or Desktop");
        return;
    }
    match save_shortcut_com(&canon, &req.details) {
        Ok(()) => {
            write_line(pipe, "ok");
        }
        Err(e) => {
            let msg = format!("{e}").replace(['\r', '\n'], " ");
            write_line(pipe, &format!("err {msg}"));
        }
    }
}

// ---------------------------------------------------------------- USB force stop / resume (#3065)

/// The number Windows gives the disk behind `device` (a volume as `\\.\D:` or a disk interface path). Opened without access
/// rights; nothing is read from the disk. Copied from rf-win's `device_eject` to keep the elevated helper tiny.
fn disk_number(device: PCWSTR) -> Option<u32> {
    // STORAGE_DEVICE_NUMBER: device type, device number, partition number
    let mut out = [0u32; 3];
    // SAFETY: the handle is opened and closed here; the output buffer is 12 bytes and the call is told so
    unsafe {
        let h = CreateFileW(device, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None).ok()?;
        let mut got = 0u32;
        let ok = DeviceIoControl(h, IOCTL_STORAGE_GET_DEVICE_NUMBER, None, 0, Some(out.as_mut_ptr() as *mut _), 12, Some(&mut got), None);
        let _ = CloseHandle(h);
        ok.ok()?;
    }
    // (7: a disk; a disc drive or virtual device has another type and its own numbering)
    (out[0] == 7).then_some(out[1])
}

/// The device node of the disk drive `letter` is on, when it is one disk that is present.
fn disk_node(letter: char) -> Option<u32> {
    let volume = wide_str(&format!(r"\\.\{}:", letter.to_ascii_uppercase()));
    let wanted = disk_number(PCWSTR(volume.as_ptr()))?;
    let mut found = None;
    // SAFETY: the device list is made and destroyed here; each structure has its size field set as the API asks, the detail
    // buffer is as long as the API said it needs, and the path read from it is NUL-ended by the API.
    unsafe {
        let set = SetupDiGetClassDevsW(Some(&GUID_DEVINTERFACE_DISK), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE).ok()?;
        for index in 0..256u32 {
            let mut iface = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &GUID_DEVINTERFACE_DISK, index, &mut iface).is_err() {
                break;
            }
            let mut need = 0u32;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut need), None);
            if need == 0 {
                continue;
            }
            let mut buf = vec![0u64; need as usize / 8 + 2];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut info = SP_DEVINFO_DATA { cbSize: size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            if SetupDiGetDeviceInterfaceDetailW(set, &iface, Some(detail), need, None, Some(&mut info)).is_err() {
                continue;
            }
            let path = PCWSTR(std::ptr::addr_of!((*detail).DevicePath) as *const u16);
            if disk_number(path) == Some(wanted) {
                found = Some(info.DevInst);
                break;
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
    }
    found
}

/// The device above `node` (a USB disk's parent is the USB device itself).
fn parent_of(node: u32) -> Option<u32> {
    let mut parent = 0u32;
    // SAFETY: writes one number
    (unsafe { CM_Get_Parent(&mut parent, node, 0) } == CR_SUCCESS).then_some(parent)
}

/// A device node's instance id (`USB\VID_...\serial`).
fn id_of(node: u32) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: the buffer's length is its own
    if unsafe { CM_Get_Device_IDW(node, &mut buf, 0) } == CR_SUCCESS { from_wide(&buf) } else { String::new() }
}

/// `usbstop <letter>`: force-stop the USB device behind the drive. Only the disk's parent node whose own id starts with `USB\`
/// is disabled, so an internal, NVMe or SCSI disk is refused before Windows is asked anything. Answers `ok <device id>` or
/// `err <code>`.
/// The user's yes for a USB request, asked by the helper itself: any program of the user can reach the helper's pipe, so a force-stop
/// (which can cut a write short) or an enable (which can undo an administrator's choice) is never done on the caller's word alone
/// (a private security report, 2026-12-18). `stop` is a drive letter for a stop, `None` for an enable of `what`.
fn confirm_usb(stop: Option<char>, what: &str) -> bool {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    use windows::Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO, MessageBoxW,
    };
    let (title, text) = match (dialog_lang(unsafe { GetUserDefaultUILanguage() }), stop) {
        (DialogLang::Russian, Some(l)) => ("rustyfiles — помощник администратора", format!("Принудительно остановить USB-диск {l}:?\n\nФайлы, которые сейчас записываются на него, могут быть потеряны. Если вы этого не просили, нажмите «Нет».")),
        (DialogLang::Russian, None) => ("rustyfiles — помощник администратора", format!("Снова включить это USB-устройство?\n\n  {what}\n\nЕсли вы этого не просили, нажмите «Нет».")),
        (DialogLang::Turkish, Some(l)) => ("rustyfiles yönetici yardımcısı", format!("{l}: USB sürücüsü zorla durdurulsun mu?\n\nŞu anda ona yazılan dosyalar kaybolabilir. Bunu siz istemediyseniz Hayır'ı seçin.")),
        (DialogLang::Turkish, None) => ("rustyfiles yönetici yardımcısı", format!("Bu USB aygıtı yeniden açılsın mı?\n\n  {what}\n\nBunu siz istemediyseniz Hayır'ı seçin.")),
        (DialogLang::ChineseSimplified, Some(l)) => ("rustyfiles 管理员辅助程序", format!("是否强制停止 USB 驱动器（{l}:）？\n\n正在写入该驱动器的文件可能会丢失。如果此操作不是您发起的，请选择“否”。")),
        (DialogLang::ChineseSimplified, None) => ("rustyfiles 管理员辅助程序", format!("是否重新启用此 USB 设备？\n\n  {what}\n\n如果此操作不是您发起的，请选择“否”。")),
        (DialogLang::ChineseTraditional, Some(l)) => ("rustyfiles 系統管理員輔助程式", format!("是否強制停止 USB 磁碟機（{l}:）？\n\n目前正在寫入該磁碟機的檔案可能會遺失。如果這不是您發起的操作，請選擇「否」。")),
        (DialogLang::ChineseTraditional, None) => ("rustyfiles 系統管理員輔助程式", format!("是否重新啟用此 USB 裝置？\n\n  {what}\n\n如果這不是您發起的操作，請選擇「否」。")),
        (DialogLang::English, Some(l)) => ("rustyfiles administrator helper", format!("Force-stop the USB drive {l}:?\n\nFiles being written to it now can be lost. If you did not ask for this, choose No.")),
        (DialogLang::English, None) => ("rustyfiles administrator helper", format!("Turn this USB device back on?\n\n  {what}\n\nIf you did not ask for this, choose No.")),
    };
    let answer = unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND | MB_SYSTEMMODAL)
    };
    answer == IDYES
}

fn serve_usb_stop(pipe: HANDLE, letter: char) {
    let Some(disk) = disk_node(letter) else {
        write_line(pipe, &format!("err {}", CR_NO_SUCH_DEVNODE.0));
        return;
    };
    let Some(parent) = parent_of(disk) else {
        write_line(pipe, &format!("err {}", CR_NO_SUCH_DEVNODE.0));
        return;
    };
    let id = id_of(parent);
    if !id.to_ascii_uppercase().starts_with("USB\\") {
        write_line(pipe, &format!("err {}", CR_ACCESS_DENIED.0));
        return;
    }
    if !confirm_usb(Some(letter.to_ascii_uppercase()), &id) {
        write_line(pipe, "declined");
        return;
    }
    // SAFETY: `parent` is a device node found by Windows' device manager; the flag keeps Windows from showing its own UI
    let r = unsafe { CM_Disable_DevNode(parent, CM_DISABLE_UI_NOT_OK) };
    if r == CR_SUCCESS {
        write_line(pipe, &format!("ok {id}"));
    } else {
        write_line(pipe, &format!("err {}", r.0));
    }
}

/// `usbresume <device id>`: enable again the USB device node with that exact instance id. The node's own id is checked once
/// more before Windows is asked, so nothing that is not a USB device is ever enabled. Answers `ok` or `err <code>`.
fn serve_usb_resume(pipe: HANDLE, id: &str) {
    let wide_id = wide_str(id);
    let mut node = 0u32;
    // SAFETY: writes one node number; the id buffer is NUL-terminated by `wide_str`
    let r = unsafe { CM_Locate_DevNodeW(&mut node, PCWSTR(wide_id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) };
    if r != CR_SUCCESS {
        write_line(pipe, &format!("err {}", r.0));
        return;
    }
    if !id_of(node).to_ascii_uppercase().starts_with("USB\\") {
        write_line(pipe, &format!("err {}", CR_ACCESS_DENIED.0));
        return;
    }
    if !confirm_usb(None, id) {
        write_line(pipe, "declined");
        return;
    }
    // SAFETY: `node` is a located device node and was checked to be a USB device
    let r = unsafe { CM_Enable_DevNode(node, 0) };
    if r == CR_SUCCESS {
        write_line(pipe, "ok");
    } else {
        write_line(pipe, &format!("err {}", r.0));
    }
}

/// `serve`: what the task runs. Listens on the user's pipe, answers one request per connection, exits after a minute without one.
/// The pipe is made as the first and only instance of its name: if another program holds the name already, the helper does not
/// serve (and the app, which checks the other end, does not believe that program either).
pub fn serve() -> u32 {
    let Some(sid) = user_sid() else { return exit::FAILED };
    let Some(sd) = Sd::new(&crate::pipe_sddl(&sid)) else { return exit::FAILED };
    let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0.0, bInheritHandle: false.into() };
    let pipe = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(crate::pipe_name(&sid)),
            FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_FIRST_PIPE_INSTANCE.0),
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            0,
            Some(&sa),
        )
    };
    if pipe.is_invalid() {
        return exit::FAILED;
    }
    let last = Arc::new(AtomicU64::new(0));
    // set while a long request (a file table) is being answered: that is not idleness
    let busy = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let elevated = is_elevated();
    let keywatch_active = Arc::new(AtomicBool::new(false));
    if elevated {
        spawn_keywatch_server(sid.clone(), keywatch_active.clone());
    }
    {
        let (last, busy, kw) = (last.clone(), busy.clone(), keywatch_active.clone());
        let expected = installed_exe();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(5));
                let is_busy = busy.load(Ordering::Relaxed);
                let replaced = unsafe { process_image(GetCurrentProcess()) }.is_some_and(|p| !same_file(&p, &expected));
                if replaced && !is_busy {
                    std::process::exit(exit::OK as i32);
                }
                let idle = (started.elapsed().as_millis() as u64).saturating_sub(last.load(Ordering::Relaxed));
                if idle > crate::IDLE_EXIT_MS && !is_busy && !kw.load(Ordering::Relaxed) {
                    std::process::exit(exit::OK as i32);
                }
            }
        });
    }
    loop {
        // (a client that connected between the create and this call is already there: ERROR_PIPE_CONNECTED)
        if let Err(e) = unsafe { ConnectNamedPipe(pipe, None) }
            && e.code() != windows::Win32::Foundation::ERROR_PIPE_CONNECTED.to_hresult()
        {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        }
        last.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
        let line = read_line(pipe);
        match line.as_deref().and_then(Request::parse) {
            Some(Request::Version) => {
                write_line(pipe, &crate::version_answer(elevated));
            }
            Some(Request::Mft(letter)) => {
                busy.store(true, Ordering::Relaxed);
                serve_mft(pipe, letter);
                busy.store(false, Ordering::Relaxed);
            }
            Some(Request::UsbStop(letter)) => {
                busy.store(true, Ordering::Relaxed);
                serve_usb_stop(pipe, letter);
                busy.store(false, Ordering::Relaxed);
            }
            Some(Request::UsbResume(ref id)) => {
                busy.store(true, Ordering::Relaxed);
                serve_usb_resume(pipe, id);
                busy.store(false, Ordering::Relaxed);
            }
            Some(Request::Shortcut(ref req)) => {
                busy.store(true, Ordering::Relaxed);
                serve_shortcut(pipe, req);
                busy.store(false, Ordering::Relaxed);
            }
            Some(Request::DeleteShared(ref paths)) => {
                busy.store(true, Ordering::Relaxed);
                serve_delete_shared(pipe, paths);
                busy.store(false, Ordering::Relaxed);
            }
            None => {
                write_line(pipe, "refused");
            }
        }
        let _ = unsafe { DisconnectNamedPipe(pipe) };
        last.store(started.elapsed().as_millis() as u64, Ordering::Relaxed);
    }
}

/// Why a request to the helper did not get an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    /// The switch was never turned on for this user (no task).
    NoTask,
    /// The helper did not come up in time.
    NotReached,
    /// Something else holds the pipe: not the Program Files copy. Its answer is not believed.
    WrongServer,
    /// The helper answered nothing readable.
    NoAnswer,
}

/// The image path of the process at the other end of a pipe.
fn server_image(pipe: HANDLE) -> Option<PathBuf> {
    unsafe {
        let mut pid = 0u32;
        GetNamedPipeServerProcessId(pipe, &mut pid).ok()?;
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let img = process_image(p);
        let _ = CloseHandle(p);
        img
    }
}

/// A connection to the helper whose other end is the Program Files copy; closed when dropped.
struct Conn(HANDLE);

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Connects to the helper, starting the task when the helper is not running, and checks who is at the other end.
fn connect() -> Result<Conn, CallError> {
    let sid = user_sid().ok_or(CallError::NoTask)?;
    let name = HSTRING::from(crate::pipe_name(&sid));
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut started = false;
    let pipe = loop {
        let h = unsafe {
            CreateFileW(
                &name,
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                // (the server may only identify us, never act as us)
                FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0),
                None,
            )
        };
        match h {
            Ok(h) => break Conn(h),
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let _ = unsafe { WaitNamedPipeW(&name, 2000) };
            }
            Err(_) => {
                if !started {
                    if !task_exists(&sid) {
                        return Err(CallError::NoTask);
                    }
                    run_task(&sid).map_err(|_| CallError::NotReached)?;
                    started = true;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if Instant::now() > deadline {
            return Err(CallError::NotReached);
        }
    };
    if server_image(pipe.0).is_some_and(|img| same_file(&img, &installed_exe())) { Ok(pipe) } else { Err(CallError::WrongServer) }
}

/// Active elevated-window keywatch connection held by RustyFiles' Dock.
pub struct KeyWatchClient {
    pipe: Conn,
    buf: String,
}

impl KeyWatchClient {
    /// Updates the watched shortcut bitmask on the running helper and renews the fail-open lease.
    pub fn send_flags(&self, watch_flags: u32) -> Result<(), CallError> {
        let line = crate::keybridge::format_keywatch_line(watch_flags);
        if write_line(self.pipe.0, &line) { Ok(()) } else { Err(CallError::NoAnswer) }
    }

    /// Renews the helper's fail-open lease without changing flags.
    pub fn send_beat(&self) -> Result<(), CallError> {
        if write_line(self.pipe.0, "keybeat") { Ok(()) } else { Err(CallError::NoAnswer) }
    }

    /// Tells the helper that the switcher closed elsewhere (click, focus loss, etc.).
    pub fn send_switcher_closed(&self) -> Result<(), CallError> {
        if write_line(self.pipe.0, "swclosed") { Ok(()) } else { Err(CallError::NoAnswer) }
    }

    /// Tells the helper that the switcher could not open for the current Alt+Tab hold.
    pub fn send_switcher_give_up(&self) -> Result<(), CallError> {
        if write_line(self.pipe.0, "swgiveup") { Ok(()) } else { Err(CallError::NoAnswer) }
    }

    /// Asks the elevated helper to focus a window owned by this client process.
    pub fn send_focus_window(&self, hwnd: isize) -> Result<(), CallError> {
        let line = crate::keybridge::format_focus_line(hwnd);
        if write_line(self.pipe.0, &line) { Ok(()) } else { Err(CallError::NoAnswer) }
    }

    /// Non-blocking drain of any pending event bytes (`keybridge::event::*`). Returns `Err` if the pipe closed.
    pub fn poll_events(&mut self, out: &mut Vec<u8>) -> Result<(), CallError> {
        let mut avail = 0u32;
        unsafe { PeekNamedPipe(self.pipe.0, None, 0, None, Some(&mut avail), None) }.map_err(|_| CallError::NoAnswer)?;
        if avail == 0 {
            return Ok(());
        }
        let mut tmp = [0u8; 256];
        let want = (avail as usize).min(tmp.len());
        let mut n = 0u32;
        unsafe { ReadFile(self.pipe.0, Some(&mut tmp[..want]), Some(&mut n), None) }.map_err(|_| CallError::NoAnswer)?;
        if n == 0 {
            return Err(CallError::NoAnswer);
        }
        for &b in &tmp[..n as usize] {
            if b == b'\n' {
                if self.buf.len() == 1 {
                    let ev = self.buf.as_bytes()[0];
                    if crate::keybridge::event::is_valid(ev) {
                        out.push(ev);
                    }
                }
                self.buf.clear();
            } else if b != b'\r' && self.buf.len() < 16 {
                self.buf.push(b as char);
            }
        }
        Ok(())
    }
}

/// Connects to the helper's opt-in keywatch pipe (starting the scheduled task if needed) and verifies the server image.
pub fn connect_keywatch(initial_flags: u32) -> Result<KeyWatchClient, CallError> {
    let sid = user_sid().ok_or(CallError::NoTask)?;
    let name = HSTRING::from(crate::key_pipe_name(&sid));
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut started = false;
    let pipe = loop {
        let h = unsafe {
            CreateFileW(
                &name,
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0),
                None,
            )
        };
        match h {
            Ok(h) => break Conn(h),
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                let _ = unsafe { WaitNamedPipeW(&name, 1000) };
            }
            Err(_) => {
                if !started {
                    if !task_exists(&sid) {
                        return Err(CallError::NoTask);
                    }
                    run_task(&sid).map_err(|_| CallError::NotReached)?;
                    started = true;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if Instant::now() > deadline {
            return Err(CallError::NotReached);
        }
    };
    if !server_image(pipe.0).is_some_and(|img| same_file(&img, &installed_exe())) {
        return Err(CallError::WrongServer);
    }
    let client = KeyWatchClient { pipe, buf: String::with_capacity(16) };
    client.send_flags(initial_flags)?;
    Ok(client)
}

// ---------------------------------------------------------------- elevated keywatch server

const SW_CMD_CLOSED: u8 = 1 << 0;
const SW_CMD_GIVE_UP: u8 = 1 << 1;

struct KwShared {
    flags: std::sync::atomic::AtomicU32,
    client_pid: std::sync::atomic::AtomicU32,
    calls: AtomicU64,
    last_beat_ms: AtomicU64,
    /// Pending switcher state bitflags from RustyFiles (`SW_CMD_CLOSED`, `SW_CMD_GIVE_UP`).
    sw_cmd: std::sync::atomic::AtomicU8,
    reinstalls: std::sync::Mutex<crate::keybridge::ReinstallLimiter>,
    epoch: Instant,
    ring: crate::keybridge::EventRing,
    writer: std::sync::OnceLock<std::thread::Thread>,
}

static KW_SHARED: std::sync::OnceLock<Arc<KwShared>> = std::sync::OnceLock::new();

fn kw_shared() -> &'static Arc<KwShared> {
    KW_SHARED.get_or_init(|| {
        Arc::new(KwShared {
            flags: std::sync::atomic::AtomicU32::new(0),
            client_pid: std::sync::atomic::AtomicU32::new(0),
            calls: AtomicU64::new(0),
            last_beat_ms: AtomicU64::new(0),
            sw_cmd: std::sync::atomic::AtomicU8::new(0),
            reinstalls: std::sync::Mutex::new(crate::keybridge::ReinstallLimiter::new()),
            epoch: Instant::now(),
            ring: crate::keybridge::EventRing::new(),
            writer: std::sync::OnceLock::new(),
        })
    })
}

fn kw_allow_client_foreground(ev: u8) {
    use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    if crate::keybridge::event::needs_foreground(ev) {
        let pid = kw_shared().client_pid.load(Ordering::Acquire);
        if pid != 0 {
            let _ = unsafe { AllowSetForegroundWindow(pid) };
        }
    }
}

/// Pipe-writer helper: grants foreground rights to `client_pid`, attaching to the current
/// foreground thread briefly if the plain call fails (never called from `kw_hook_proc`).
fn kw_grant_client_foreground(client_pid: u32) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, GetForegroundWindow, GetWindowThreadProcessId, IsHungAppWindow,
    };
    if client_pid == 0 {
        return;
    }
    if unsafe { AllowSetForegroundWindow(client_pid) }.is_ok() {
        return;
    }
    let front = unsafe { GetForegroundWindow() };
    let theirs = unsafe { GetWindowThreadProcessId(front, None) };
    let mine = unsafe { GetCurrentThreadId() };
    if theirs != 0 && theirs != mine && !unsafe { IsHungAppWindow(front) }.as_bool() {
        let attached = unsafe { AttachThreadInput(mine, theirs, true) }.as_bool();
        let _ = unsafe { AllowSetForegroundWindow(client_pid) };
        if attached {
            let _ = unsafe { AttachThreadInput(mine, theirs, false) };
        }
    }
}

/// Pipe-writer helper: activates `hwnd` only if it is a live window owned by `client_pid`.
fn kw_focus_client_window(hwnd: isize, client_pid: u32) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId,
        IsHungAppWindow, IsWindow, SetForegroundWindow, SwitchToThisWindow,
    };
    if hwnd == 0 || client_pid == 0 {
        return;
    }
    let h = HWND(hwnd as *mut _);
    if !unsafe { IsWindow(Some(h)) }.as_bool() {
        return;
    }
    let mut win_pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut win_pid));
    }
    if win_pid != client_pid {
        return;
    }
    if unsafe { GetForegroundWindow() } == h {
        return;
    }
    let _ = unsafe { AllowSetForegroundWindow(client_pid) };
    let _ = unsafe { SetForegroundWindow(h) };
    if unsafe { GetForegroundWindow() } == h {
        return;
    }
    let front = unsafe { GetForegroundWindow() };
    let theirs = unsafe { GetWindowThreadProcessId(front, None) };
    let mine = unsafe { GetCurrentThreadId() };
    if theirs != 0 && theirs != mine && !unsafe { IsHungAppWindow(front) }.as_bool() {
        let attached = unsafe { AttachThreadInput(mine, theirs, true) }.as_bool();
        let _ = unsafe { AllowSetForegroundWindow(client_pid) };
        let _ = unsafe { BringWindowToTop(h) };
        let _ = unsafe { SetForegroundWindow(h) };
        if attached {
            let _ = unsafe { AttachThreadInput(mine, theirs, false) };
        }
    }
    if unsafe { GetForegroundWindow() } != h {
        unsafe { SwitchToThisWindow(h, true) };
    }
}

fn kw_now_ms(sh: &KwShared) -> u64 {
    sh.epoch.elapsed().as_millis() as u64
}

fn kw_send_mask(win_tap_vk: Option<u16>) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    };
    let mk = |vk: u16, flags: KEYBD_EVENT_FLAGS| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: crate::keybridge::KEY_MASK_TAG } },
    };
    let mask = crate::keybridge::KEY_MASK_VK;
    if let Some(win_vk) = win_tap_vk {
        if !matches!(win_vk, 0x5B | 0x5C) {
            return false;
        }
        let inputs = [mk(mask, KEYBD_EVENT_FLAGS(0)), mk(mask, KEYEVENTF_KEYUP), mk(win_vk, KEYEVENTF_KEYUP | KEYEVENTF_EXTENDEDKEY)];
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
    } else {
        let inputs = [mk(mask, KEYBD_EVENT_FLAGS(0)), mk(mask, KEYEVENTF_KEYUP)];
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize == inputs.len() }
    }
}

fn kw_probe(vk: u32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
}

fn kw_seed_mods() -> crate::keybridge::Mods {
    use crate::keybridge::{VK_LCONTROL, VK_LSHIFT, VK_RCONTROL, VK_RSHIFT};
    crate::keybridge::Mods::seeded(kw_probe(VK_LSHIFT), kw_probe(VK_RSHIFT), kw_probe(VK_LCONTROL), kw_probe(VK_RCONTROL))
}

/// True when the active desktop / foreground window cannot deliver keys to our High-IL hook
/// (for example the secure desktop on `Win+L`/UAC where `GetForegroundWindow()` is null, or a
/// `SYSTEM`/protected process whose token we may not read).
fn kw_front_out_of_reach() -> bool {
    use windows::Win32::Security::{TOKEN_MANDATORY_LABEL, TokenIntegrityLevel};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == 0 {
            return true;
        }
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true;
        };
        let mut tok = HANDLE::default();
        let opened = OpenProcessToken(proc_h, TOKEN_QUERY, &mut tok).is_ok();
        let _ = CloseHandle(proc_h);
        if !opened {
            return true;
        }
        let mut len = 0u32;
        let _ = GetTokenInformation(tok, TokenIntegrityLevel, None, 0, &mut len);
        let mut buf = [0u64; 16];
        let cap = (buf.len() * size_of::<u64>()) as u32;
        let ok = len > 0
            && len <= cap
            && GetTokenInformation(tok, TokenIntegrityLevel, Some(buf.as_mut_ptr() as *mut _), cap, &mut len).is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return true;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid.0 as *const u8;
        if sid.is_null() {
            return true;
        }
        let count = *sid.add(1) as usize;
        if count == 0 || count > 15 {
            return true;
        }
        let rid = *(sid.add(8 + (count - 1) * 4) as *const u32);
        rid > 0x3000
    }
}

unsafe extern "system" fn kw_hook_proc(
    code: i32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, KBDLLHOOKSTRUCT, WM_KEYDOWN, WM_SYSKEYDOWN};
    thread_local! {
        static STATE: std::cell::RefCell<Option<crate::keybridge::ElevatedKeyState>> = const { std::cell::RefCell::new(None) };
        static LATE_UP: std::cell::Cell<([(u8, u8); 8], usize)> = const { std::cell::Cell::new(([(0, 0); 8], 0)) };
    }
    if code >= 0 {
        let info = unsafe { &*(lp.0 as *const KBDLLHOOKSTRUCT) };
        let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let injected = info.flags.0 & 0x10 != 0;
        let alt_down = info.flags.0 & 0x20 != 0;
        let vk = info.vkCode;
        let scan = info.scanCode;
        let extra = info.dwExtraInfo;
        let swallow = STATE.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                if !down && !injected && vk < 256 {
                    LATE_UP.with(|l| {
                        let (mut arr, mut n) = l.get();
                        if n < arr.len() {
                            arr[n] = (vk as u8, scan as u8);
                            n += 1;
                            l.set((arr, n));
                        }
                    });
                }
                return false;
            };
            let st = slot.get_or_insert_with(|| crate::keybridge::ElevatedKeyState::seeded(kw_seed_mods()));
            let sh = kw_shared();
            sh.calls.fetch_add(1, Ordering::Relaxed);
            let sw_bits = sh.sw_cmd.swap(0, Ordering::AcqRel);
            if sw_bits & SW_CMD_CLOSED != 0 {
                st.switcher_closed();
            }
            if sw_bits & SW_CMD_GIVE_UP != 0 {
                st.switcher_give_up();
            }
            let last_beat = sh.last_beat_ms.load(Ordering::Acquire);
            let lease_ok = last_beat != 0 && kw_now_ms(sh).saturating_sub(last_beat) <= crate::keybridge::LEASE_TIMEOUT_MS;
            let watch = if lease_ok { sh.flags.load(Ordering::Relaxed) } else { 0 };
            let outcome = st.on_event(
                crate::keybridge::KeyEvent { vk, scan, down, injected, extra, alt_down },
                watch,
                kw_probe,
            );
            let emit = |ev: u8| {
                if ev != 0 {
                    kw_allow_client_foreground(ev);
                    let sh = kw_shared();
                    sh.ring.push(ev);
                    if let Some(t) = sh.writer.get() {
                        t.unpark();
                    }
                }
            };
            let out = if outcome.tap_mask_vk != 0 {
                let ok = kw_send_mask(Some(outcome.tap_mask_vk));
                st.finish_tap(outcome.tap_mask_vk);
                if ok {
                    emit(outcome.emit);
                    true
                } else {
                    false
                }
            } else if outcome.send_mask {
                let ok = kw_send_mask(None);
                if outcome.swallow {
                    if ok {
                        st.mark_combo_masked();
                        emit(outcome.emit);
                        true
                    } else {
                        st.revert_swallowed(vk);
                        false
                    }
                } else {
                    emit(outcome.emit);
                    false
                }
            } else {
                emit(outcome.emit);
                outcome.swallow
            };
            LATE_UP.with(|l| {
                let (arr, n) = l.get();
                if n > 0 {
                    for &(late_vk, late_scan) in &arr[..n] {
                        st.note_late_release(u32::from(late_vk), u32::from(late_scan));
                    }
                    l.set(([(0, 0); 8], 0));
                }
            });
            out
        });
        if swallow {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

fn spawn_ll_hook(
    name: &str,
    proc: unsafe extern "system" fn(i32, windows::Win32::Foundation::WPARAM, windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT,
) -> Option<(u32, std::thread::JoinHandle<()>)> {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    };
    let (tid_tx, tid_rx) = std::sync::mpsc::channel::<u32>();
    let thread = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let tid = unsafe { GetCurrentThreadId() };
            let mut probe = MSG::default();
            unsafe {
                let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);
            }
            let Ok(hook) = (unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), None, 0) }) else {
                let _ = tid_tx.send(0);
                return;
            };
            let _ = tid_tx.send(tid);
            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
                let _ = unsafe { TranslateMessage(&msg) };
                unsafe { DispatchMessageW(&msg) };
            }
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        })
        .ok()?;
    let tid = tid_rx.recv().unwrap_or(0);
    if tid == 0 {
        let _ = thread.join();
        return None;
    }
    Some((tid, thread))
}

fn spawn_kw_hook() -> Option<(u32, std::thread::JoinHandle<()>)> {
    spawn_ll_hook("rf-elev-keys", kw_hook_proc)
}

fn kw_last_input() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let _ = unsafe { GetLastInputInfo(&mut li) };
    li.dwTime
}

fn stop_kw_hook(hook_tid: u32, hook_thread: std::thread::JoinHandle<()>) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    let _ = unsafe { PostThreadMessageW(hook_tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
    let _ = hook_thread.join();
}

fn spawn_keywatch_server(sid: String, active: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("rf-elev-keypipe".into())
        .spawn(move || {
            use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_NOREMOVE, PeekMessageW};
            // Initialize a message queue so `AttachThreadInput` always succeeds on this thread.
            let mut probe = MSG::default();
            unsafe {
                let _ = PeekMessageW(&mut probe, None, 0, 0, PM_NOREMOVE);
            }
            let Some(sd) = Sd::new(&crate::pipe_sddl(&sid)) else { return };
            let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0.0, bInheritHandle: false.into() };
            let pipe = unsafe {
                CreateNamedPipeW(
                    &HSTRING::from(crate::key_pipe_name(&sid)),
                    FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_FIRST_PIPE_INSTANCE.0),
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    4096,
                    4096,
                    0,
                    Some(&sa),
                )
            };
            if pipe.is_invalid() {
                return;
            }
            let _ = kw_shared().writer.set(std::thread::current());
            loop {
                if let Err(e) = unsafe { ConnectNamedPipe(pipe, None) }
                    && e.code() != windows::Win32::Foundation::ERROR_PIPE_CONNECTED.to_hresult()
                {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                active.store(true, Ordering::Relaxed);
                let sh = kw_shared();
                let mut client_pid = 0u32;
                if unsafe { GetNamedPipeClientProcessId(pipe, &mut client_pid) }.is_ok() {
                    sh.client_pid.store(client_pid, Ordering::Release);
                } else {
                    sh.client_pid.store(0, Ordering::Release);
                }
                sh.ring.clear();
                sh.flags.store(0, Ordering::Relaxed);
                sh.last_beat_ms.store(0, Ordering::Release);
                sh.sw_cmd.store(0, Ordering::Release);
                serve_keywatch_session(pipe);
                sh.client_pid.store(0, Ordering::Release);
                sh.flags.store(0, Ordering::Relaxed);
                sh.last_beat_ms.store(0, Ordering::Release);
                sh.sw_cmd.store(0, Ordering::Release);
                sh.ring.clear();
                let _ = unsafe { DisconnectNamedPipe(pipe) };
                active.store(false, Ordering::Relaxed);
            }
        })
        .ok();
}

fn kw_write_event(pipe: HANDLE, ev: u8) -> bool {
    let pkt = [ev, b'\n'];
    let mut written = 0u32;
    unsafe { WriteFile(pipe, Some(&pkt), Some(&mut written), None) }.is_ok() && written == 2
}

fn serve_keywatch_session(pipe: HANDLE) {
    let sh = kw_shared();
    if sh.reinstalls.lock().unwrap_or_else(|e| e.into_inner()).in_cooldown(kw_now_ms(sh)) {
        if kw_write_event(pipe, crate::keybridge::event::GIVE_UP) {
            let _ = unsafe { FlushFileBuffers(pipe) };
        }
        return;
    }
    let Some((mut hook_tid, mut hook_thread)) = spawn_kw_hook() else {
        if kw_write_event(pipe, crate::keybridge::event::GIVE_UP) {
            let _ = unsafe { FlushFileBuffers(pipe) };
        }
        return;
    };
    let mut last_calls = sh.calls.load(Ordering::Relaxed);
    let mut silent_drop = crate::keybridge::SilentDropDetector::new();
    let mut unanswered_strikes = 0u8;
    let mut last_check = Instant::now();
    let mut fast_poll_until: Option<Instant> = None;
    let mut in_buf = String::with_capacity(64);
    let mut alive = true;

    while alive {
        while let Some(ev) = sh.ring.pop() {
            if crate::keybridge::event::needs_foreground(ev) {
                kw_grant_client_foreground(sh.client_pid.load(Ordering::Acquire));
                fast_poll_until = Some(Instant::now() + Duration::from_millis(200));
            }
            if !kw_write_event(pipe, ev) {
                alive = false;
                break;
            }
        }
        if !alive {
            break;
        }
        let mut avail = 0u32;
        if unsafe { PeekNamedPipe(pipe, None, 0, None, Some(&mut avail), None) }.is_err() {
            break;
        }
        if avail > 0 {
            let mut tmp = [0u8; 256];
            let want = (avail as usize).min(tmp.len());
            let mut n = 0u32;
            if unsafe { ReadFile(pipe, Some(&mut tmp[..want]), Some(&mut n), None) }.is_err() || n == 0 {
                break;
            }
            for &b in &tmp[..n as usize] {
                if b == b'\n' {
                    if let Some(cmd) = crate::keybridge::parse_command_line(&in_buf) {
                        match cmd {
                            crate::keybridge::ClientCmd::Flags(f) => {
                                sh.flags.store(f, Ordering::Relaxed);
                                sh.last_beat_ms.store(kw_now_ms(sh).max(1), Ordering::Release);
                            }
                            crate::keybridge::ClientCmd::Beat => {
                                sh.last_beat_ms.store(kw_now_ms(sh).max(1), Ordering::Release);
                            }
                            crate::keybridge::ClientCmd::SwitcherClosed => {
                                sh.sw_cmd.fetch_or(SW_CMD_CLOSED, Ordering::Release);
                            }
                            crate::keybridge::ClientCmd::SwitcherGiveUp => {
                                sh.sw_cmd.fetch_or(SW_CMD_GIVE_UP, Ordering::Release);
                            }
                            crate::keybridge::ClientCmd::FocusWindow(hwnd) => {
                                kw_focus_client_window(hwnd, sh.client_pid.load(Ordering::Acquire));
                            }
                        }
                    }
                    in_buf.clear();
                } else if b != b'\r' && in_buf.len() < 64 {
                    in_buf.push(b as char);
                }
            }
            continue;
        }
        if last_check.elapsed() >= Duration::from_millis(250) {
            last_check = Instant::now();
            let now_ms = kw_now_ms(sh);
            let calls = sh.calls.load(Ordering::Relaxed);
            let remote_fg = sh.flags.load(Ordering::Relaxed) & crate::keybridge::flags::REMOTE_FG != 0;
            if calls > last_calls {
                unanswered_strikes = 0;
                silent_drop.reset();
            } else if remote_fg || kw_front_out_of_reach() {
                unanswered_strikes = 0;
                silent_drop.reset();
            } else if silent_drop.step(
                kw_last_input(),
                || crate::keybridge::KeyBits::sample_keyboard(kw_probe),
                || sh.calls.load(Ordering::Relaxed) > calls,
            ) {
                unanswered_strikes = unanswered_strikes.saturating_add(1);
            }
            last_calls = calls;
            let dead = hook_thread.is_finished();
            let dropped = unanswered_strikes >= 2;
            if dead || dropped {
                let decision = sh.reinstalls.lock().unwrap_or_else(|e| e.into_inner()).try_reinstall(now_ms);
                match decision {
                    crate::keybridge::ReinstallDecision::Deferred => {}
                    crate::keybridge::ReinstallDecision::Allow => {
                        unanswered_strikes = 0;
                        silent_drop.reset();
                        sh.ring.push(crate::keybridge::event::LOST);
                        stop_kw_hook(hook_tid, hook_thread);
                        let Some((t, h)) = spawn_kw_hook() else {
                            let _ = kw_write_event(pipe, crate::keybridge::event::LOST);
                            if kw_write_event(pipe, crate::keybridge::event::GIVE_UP) {
                                let _ = unsafe { FlushFileBuffers(pipe) };
                            }
                            return;
                        };
                        hook_tid = t;
                        hook_thread = h;
                        last_calls = sh.calls.load(Ordering::Relaxed);
                    }
                    crate::keybridge::ReinstallDecision::GiveUp => {
                        let _ = kw_write_event(pipe, crate::keybridge::event::LOST);
                        if kw_write_event(pipe, crate::keybridge::event::GIVE_UP) {
                            let _ = unsafe { FlushFileBuffers(pipe) };
                        }
                        stop_kw_hook(hook_tid, hook_thread);
                        return;
                    }
                }
            }
        }
        let park_ms = if fast_poll_until.is_some_and(|t| Instant::now() < t) {
            2
        } else {
            fast_poll_until = None;
            25
        };
        std::thread::park_timeout(Duration::from_millis(park_ms));
    }

    stop_kw_hook(hook_tid, hook_thread);
}

/// Sends one request to the helper and returns its answer line, starting the task when the helper is not running. For the
/// requests that answer one line (not `mft`: see [`call_mft`]).
pub fn call(req: &Request) -> Result<String, CallError> {
    let pipe = connect()?;
    let answer = if write_line(pipe.0, &req.line()) { read_line(pipe.0) } else { None };
    answer.filter(|a| !a.is_empty()).ok_or(CallError::NoAnswer)
}

/// Why asking the helper for a file table gave nothing (the app then walks the folders instead).
#[derive(Debug)]
pub enum MftError {
    /// The helper could not be reached or is not the Program Files copy.
    Call(CallError),
    /// What came back was not a good stream. [`wire::WireError::BadMagic`] means an old helper that does not know the request.
    Wire(wire::WireError),
    /// The caller cancelled.
    Cancelled,
    /// [`MFT_CLIENT_TIME_LIMIT`] passed.
    TimedOut,
}

/// How long the app waits for a whole file table (the helper's own limit is shorter: this one is for a helper that hangs).
pub const MFT_CLIENT_TIME_LIMIT: Duration = Duration::from_secs(20 * 60);

/// Asks the helper for the file table of `letter:` and hands every name to `on_link` as it arrives; `progress` gets the number of
/// links so far. Blocks (never on the interface's thread). `cancel` set: the read stops and the pipe is closed, which stops the helper
/// too. The caller drops what `on_link` collected when this is `Err`.
pub fn call_mft(
    letter: char,
    cancel: &AtomicBool,
    on_link: impl FnMut(&wire::WireLink<'_>),
    progress: impl FnMut(u64),
) -> Result<u64, MftError> {
    let pipe = connect().map_err(MftError::Call)?;
    if !write_line(pipe.0, &Request::Mft(letter).line()) {
        return Err(MftError::Call(CallError::NoAnswer));
    }
    let stop = Arc::new(AtomicBool::new(false));
    let timed_out = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let addr = pipe.0.0 as usize;
    let result = std::thread::scope(|sc| {
        // a read that waits cannot see the flag: this one ends it
        sc.spawn(|| {
            let deadline = Instant::now() + MFT_CLIENT_TIME_LIMIT;
            while !done.load(Ordering::Relaxed) {
                if cancel.load(Ordering::Relaxed) || Instant::now() > deadline {
                    timed_out.store(!cancel.load(Ordering::Relaxed), Ordering::Relaxed);
                    stop.store(true, Ordering::Relaxed);
                    let _ = unsafe { CancelIoEx(HANDLE(addr as *mut _), None) };
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let mut io = PipeIo { h: pipe.0, stop: Some(stop.clone()) };
        let r = wire::read_stream(&mut io, on_link, progress);
        done.store(true, Ordering::Relaxed);
        r
    });
    match result {
        Ok((_, n)) => Ok(n),
        Err(_) if cancel.load(Ordering::Relaxed) => Err(MftError::Cancelled),
        Err(_) if timed_out.load(Ordering::Relaxed) => Err(MftError::TimedOut),
        Err(e) => Err(MftError::Wire(e)),
    }
}

/// What came of asking Windows for administrator rights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptResult {
    /// The helper ran with the rights and returned this exit code ([`crate::exit`]).
    Ran(u32),
    /// The user said no in Windows' prompt.
    Declined,
    /// The helper could not be started (missing beside the app?).
    NotStarted,
}

/// Runs the helper that lies beside the app with `args` through Windows' prompt (UAC) and waits for it. Blocks: never on the
/// interface's thread.
pub fn run_elevated(helper: &Path, args: &str) -> PromptResult {
    let file = HSTRING::from(helper.as_os_str());
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        return if e.code() == ERROR_CANCELLED.to_hresult() { PromptResult::Declined } else { PromptResult::NotStarted };
    }
    if info.hProcess.is_invalid() {
        return PromptResult::NotStarted;
    }
    let mut code = exit::FAILED;
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
    }
    PromptResult::Ran(code)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dialog_language_follows_the_windows_ui_language() {
        use super::{DialogLang, dialog_lang};
        for id in [0x0004, 0x0804, 0x1004] {
            assert_eq!(dialog_lang(id), DialogLang::ChineseSimplified, "{id:#06x}");
        }
        for id in [0x0404, 0x0C04, 0x1404, 0x7C04] {
            assert_eq!(dialog_lang(id), DialogLang::ChineseTraditional, "{id:#06x}");
        }
        assert_eq!(dialog_lang(0x041F), DialogLang::Turkish);
        assert_eq!(dialog_lang(0x0419), DialogLang::Russian);
        assert_eq!(dialog_lang(0x0409), DialogLang::English);
        // Unsupported UI languages fall back to English.
        assert_eq!(dialog_lang(0x0411), DialogLang::English);
        assert_eq!(dialog_lang(0x0407), DialogLang::English);
    }

    /// The helper's place is Windows' own Program Files, in a process where the variables were changed too.
    #[test]
    fn the_helpers_place_does_not_come_from_the_environment() {
        let before = super::installed_exe();
        assert!(before.is_absolute() && before.ends_with(std::path::Path::new(super::INSTALL_DIR_NAME).join(super::EXE_NAME)), "{before:?}");
        // SAFETY: the other tests of this crate read no environment.
        unsafe {
            std::env::set_var("ProgramW6432", r"C:\Users\Public");
            std::env::set_var("ProgramFiles", r"C:\Users\Public");
        }
        assert_eq!(super::installed_exe(), before);
    }

    #[test]
    fn helper_image_check_matches_current_and_old_copies_only_in_helper_dir() {
        let base = std::env::temp_dir().join(format!("rf-elev-img-test-{}", std::process::id()));
        let other = base.join("other");
        let _ = std::fs::create_dir_all(&other);
        let exe = base.join("rustyfiles-elevated.exe");
        let old = base.join("rustyfiles-elevated.old-28632");
        let foreign = base.join("notepad.exe");
        let outside = other.join("rustyfiles-elevated.exe");
        for p in [&exe, &old, &foreign, &outside] {
            let _ = std::fs::write(p, b"");
        }
        assert!(super::is_helper_image_in_dir(&exe, &base));
        assert!(super::is_helper_image_in_dir(&old, &base));
        assert!(!super::is_helper_image_in_dir(&foreign, &base));
        assert!(!super::is_helper_image_in_dir(&outside, &base));
        let _ = std::fs::remove_dir_all(&base);
    }
}
