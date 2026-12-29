//! A private copy of the running recorder performs the swap. Neither the old
//! nor the new installed image is mapped by the helper during replacement.
//! The only inputs are a fixed mode switch and a digest over a private pipe.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::{Child, Command, ExitCode, Stdio};
use std::ptr::null_mut;
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tempfile::TempPath;
use uuid::Uuid;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, ERROR_USER_MAPPED_FILE, GENERIC_READ,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_INFO, FILE_SHARE_READ,
    FileRenameInfo, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::IsUserAnAdmin;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

const INSTALL: &str = "--ar-update-install";
const RESTART: &str = "--ar-update-restart";
const PREFIX: &str = ".ar-update-";
const ACK: &[u8; 4] = b"AR!\n";
const STARTUP: Duration = Duration::from_secs(120);
static RESTARTED_BY: Mutex<Option<Parent>> = Mutex::new(None);
type Hash = [u8; 32];

fn check(condition: bool, message: &'static str) -> io::Result<()> {
    if condition { Ok(()) } else { Err(io::Error::other(message)) }
}

fn executable() -> io::Result<PathBuf> {
    // SAFETY: this reads the current token and takes no pointers.
    check(unsafe { IsUserAnAdmin() } == 0, "Restart Audio Recorder without administrator privileges.")?;
    let path = std::env::current_exe()?.canonicalize()?;
    check(
        matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_) | Prefix::Disk(_))),
        "Move Audio Recorder to a local, writable folder to update.",
    )?;
    Ok(path)
}

fn helper_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(PREFIX)?.strip_suffix(".exe"))
        .is_some_and(|id| Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id))
}

fn retry<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let error = match operation() {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        if Instant::now() >= deadline
            || !matches!(
                error.raw_os_error().map(|n| n as u32),
                Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_USER_MAPPED_FILE)
            )
        {
            return Err(error);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn pin(path: &Path, movable: bool) -> io::Result<File> {
    let file = File::options()
        .access_mode(GENERIC_READ | if movable { DELETE } else { 0 })
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = file.metadata()?;
    check(info.is_file() && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, "Invalid update file.")?;
    Ok(file)
}

fn hash(mut file: &File) -> io::Result<Hash> {
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    Ok(digest.finalize().into())
}

fn verified(path: &Path, expected: Hash, movable: bool) -> io::Result<File> {
    let file = retry(|| pin(path, movable))?;
    check(hash(&file)? == expected, "The update files changed on disk.")?;
    Ok(file)
}

fn create(path: PathBuf, mut source: impl Read) -> io::Result<TempPath> {
    let mut writer = File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&path)?;
    let path = TempPath::try_from_path(path)?;
    let result = io::copy(&mut source, &mut writer).and_then(|_| writer.sync_all());
    drop(writer);
    result.map(|()| path)
}

pub(super) struct Pending {
    // Deny writes and renames from verification until the helper takes over.
    // Drop these handles before TempPath tries to clean up on cancellation.
    _app: File,
    _helper: File,
    _payload: File,
    helper: TempPath,
    payload: TempPath,
    digest: Hash,
}

pub(super) fn stage(bytes: &[u8]) -> Result<Pending, String> {
    prepare(bytes).map_err(|error| format!("Could not prepare the update in the application folder. {error}"))
}

fn prepare(bytes: &[u8]) -> io::Result<Pending> {
    let app = executable()?;
    prepare_in(&app, bytes)
}

fn prepare_in(app: &Path, bytes: &[u8]) -> io::Result<Pending> {
    let original = pin(app, false)?;
    let helper = create(app.with_file_name(format!("{PREFIX}{}.exe", Uuid::new_v4())), &original)?;
    let payload = create(helper.with_extension("tmp"), bytes)?;
    let digest = Sha256::digest(bytes).into();
    let old = hash(&pin(app, false)?)?;
    Ok(Pending {
        _app: original,
        _helper: verified(&helper, old, false)?,
        _payload: verified(&payload, digest, false)?,
        helper,
        payload,
        digest,
    })
}

impl Pending {
    pub(super) fn launch(mut self) -> Result<(), String> {
        let mut child = spawn(&self.helper, INSTALL).map_err(|e| format!("Could not start the updater. {e}"))?;
        // Only commit after the helper has opened our real process handle.
        // On timeout closing stdin cancels the helper, even if it starts late.
        acknowledge(&mut child, Duration::from_secs(5))
            .and_then(|()| {
                child
                    .stdin
                    .as_mut()
                    .expect("piped stdin")
                    .write_all(&self.digest)
            })
            .map_err(|e| format!("The updater did not start. {e}"))?;
        self.payload.disable_cleanup(true);
        self.helper.disable_cleanup(true);
        Ok(())
    }
}

fn spawn(exe: &Path, mode: &str) -> io::Result<Child> {
    // Rust creates the server ends of these anonymous Windows pipes in
    // this process. Parent::connect checks that peer, never a PID argument.
    Command::new(exe)
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
}

fn signal_ready() -> io::Result<()> {
    let mut pipe = io::stdout().lock();
    pipe.write_all(ACK)?;
    pipe.flush()
}

fn acknowledge(child: &mut Child, timeout: Duration) -> io::Result<()> {
    let mut pipe = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    thread::Builder::new().spawn(move || {
        let mut response = [0; ACK.len()];
        let _ = tx.send(pipe.read_exact(&mut response).is_ok() && response == *ACK);
    })?;
    check(matches!(rx.recv_timeout(timeout), Ok(true)), "No startup confirmation was received.")
}

struct Parent {
    process: OwnedHandle,
    path: PathBuf,
    image: File,
}

impl Parent {
    fn connect(current: &Path) -> io::Result<Self> {
        let mut pid = 0;
        // SAFETY: stdin is borrowed for this call and pid is a writable u32.
        if unsafe { GetNamedPipeServerProcessId(io::stdin().as_raw_handle(), &raw mut pid) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: request a non-inheritable, wait/query-only process handle.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcess returned a new, non-null handle owned by us.
        let process = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut buf = vec![0; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: the live process handle supports query and len gives the buffer capacity in WCHARs.
        if unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &raw mut len) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let path = PathBuf::from(OsString::from_wide(&buf[..len as usize])).canonicalize()?;
        check(
            path.parent() == current.parent()
                && path != current
                && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")),
            "The update must come from the running app in this folder.",
        )?;
        let image = pin(&path, false)?;
        Ok(Self { process, path, image })
    }

    fn wait(&self) -> io::Result<()> {
        // SAFETY: the owned process handle remains valid throughout the wait.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), STARTUP.as_millis() as u32) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(io::Error::other("Audio Recorder did not close in time.")),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

pub fn dispatch() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next()?;
    if mode != INSTALL && mode != RESTART {
        return None;
    }
    let Ok(current) = executable() else { return Some(ExitCode::FAILURE) };
    if args.next().is_some() || (mode == INSTALL && !helper_name(&current)) {
        return Some(ExitCode::FAILURE);
    }
    let Ok(parent) = Parent::connect(&current) else { return Some(ExitCode::FAILURE) };
    if mode == RESTART {
        // Wait for the helper to release the library before main tries to
        // acquire it. Keep the pipe peer's image pinned until cleanup.
        let mut go = [0];
        if !helper_name(&parent.path) || io::stdin().read_exact(&mut go).is_err() || go != [1] {
            return Some(ExitCode::FAILURE);
        }
        *RESTARTED_BY.lock().expect("startup handoff") = Some(parent);
        return None;
    }
    // Before the digest arrives, the original app is still responsible for
    // errors and cancellation. Only display our own dialog after handoff.
    let Ok(helper) = pin(&current, false) else { return Some(ExitCode::FAILURE) };
    let mut digest = [0; 32];
    if signal_ready().is_err() || io::stdin().read_exact(&mut digest).is_err() {
        return Some(ExitCode::FAILURE);
    }
    Some(match install(&current, &helper, parent, digest) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let message: Vec<u16> = format!("Could not complete the update.\n\n{error}\0")
                .encode_utf16()
                .collect();
            // SAFETY: the strings are NUL-terminated and live throughout the modal call.
            unsafe {
                MessageBoxW(null_mut(), message.as_ptr(), windows_sys::w!("Audio Recorder"), MB_ICONERROR | MB_OK);
            }
            ExitCode::FAILURE
        }
    })
}

/// Called once the relaunched recorder has opened its sessions window.
pub fn ready() {
    let Some(parent) = RESTARTED_BY.lock().expect("startup handoff").take() else { return };
    let _ = signal_ready();
    // The helper cannot remove its own mapped executable.
    let _ = thread::Builder::new().spawn(move || {
        if parent.wait().is_ok() {
            drop(parent.image);
            let _ = retry(|| fs::remove_file(&parent.path));
        }
    });
}

fn lock_library() -> io::Result<File> {
    ar_library::acquire_instance_lock(&ar_library::Paths::detect())
        .ok_or_else(|| io::Error::other("The recording library is in use. Close the other app and try again."))
}

fn install(helper: &Path, local: &File, parent: Parent, digest: Hash) -> io::Result<()> {
    let old = hash(local)?;
    check(hash(&parent.image)? == old, "The updater does not match the running app.")?;
    let mut payload = TempPath::try_from_path(helper.with_extension("tmp"))?;
    parent.wait()?;
    let lock = lock_library()?;
    let app = parent.path;
    let swap = || {
        let staged = verified(&payload, digest, true)?;
        let backup = create(helper.with_extension("bak"), pin(helper, false)?)?;
        let rollback = verified(&backup, old, true)?;
        // The helper's own read-only pin would block the replacement.
        drop(parent.image);
        replace(&staged, &app)?;
        Ok((backup, rollback))
    };
    let (mut backup, rollback) = match swap() {
        Ok(files) => files,
        Err(error) => {
            restart(&app, old, lock)?;
            return Err(error);
        }
    };
    payload.disable_cleanup(true);
    // From here on, keep the backup unless startup or restoration succeeds.
    backup.disable_cleanup(true);
    let error = match restart(&app, digest, lock) {
        Ok(Startup::Ready) => {
            drop(rollback);
            let _ = retry(|| fs::remove_file(&backup));
            return Ok(());
        }
        Ok(Startup::Unconfirmed) => {
            return Err(io::Error::other(format!(
                "The new version is still running but has not confirmed startup. The previous version is in {}.",
                backup.display()
            )));
        }
        Err(error) => error,
    };
    let restored = lock_library().and_then(|lock| {
        replace(&rollback, &app)?;
        drop(rollback);
        restart(&app, old, lock)
    });
    match restored {
        Ok(_) => Err(io::Error::other(format!("The previous version was restored. {error}"))),
        Err(reason) => Err(io::Error::other(format!(
            "Could not restart the app. {error}\nRecovery failed. {reason}\nCheck {} and {}.",
            app.display(),
            backup.display()
        ))),
    }
}

enum Startup {
    Ready,
    Unconfirmed,
}

// An error permits rollback only if the child never launched or has exited.
// Never kill or replace an app that might already be recording.
fn restart(app: &Path, digest: Hash, lock: File) -> io::Result<Startup> {
    let _image = verified(app, digest, false)?;
    let mut child = retry(|| spawn(app, RESTART))?;
    drop(lock);
    let result = child
        .stdin
        .as_mut()
        .expect("piped stdin")
        .write_all(&[1])
        .and_then(|()| acknowledge(&mut child, STARTUP));
    let Err(error) = result else { return Ok(Startup::Ready) };
    drop(child.stdin.take());
    // SAFETY: the child owns the process handle throughout the wait.
    if unsafe { WaitForSingleObject(child.as_raw_handle(), 2000) } == WAIT_OBJECT_0 {
        Err(error)
    } else {
        Ok(Startup::Unconfirmed)
    }
}

// Rename the exact file we verified, retaining its deny-write/delete handle.
// FileRenameInfo replaces the destination atomically on the same volume.
fn replace(source: &File, destination: &Path) -> io::Result<()> {
    let name: Vec<_> = destination.as_os_str().encode_wide().chain([0]).collect();
    let bytes = (name.len() - 1) * size_of::<u16>();
    let len = std::mem::offset_of!(FILE_RENAME_INFO, FileName) + bytes + size_of::<u16>();
    let mut storage = vec![FILE_RENAME_INFO::default(); len.div_ceil(size_of::<FILE_RENAME_INFO>())];
    let info = storage.as_mut_ptr();
    // SAFETY: storage is aligned for FILE_RENAME_INFO with space for all of
    // the trailing UTF-16 name. FileNameLength excludes the terminator.
    unsafe {
        (*info).Anonymous.ReplaceIfExists = true;
        (*info).FileNameLength = bytes as u32;
        name.as_ptr()
            .copy_to_nonoverlapping((&raw mut (*info).FileName).cast(), name.len());
    }
    retry(|| {
        // SAFETY: source and storage outlive the call. len is in bytes.
        if unsafe { SetFileInformationByHandle(source.as_raw_handle(), FileRenameInfo, info.cast(), len as u32) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_update_releases_and_removes_only_its_own_files() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Audio & Żółć.exe");
        fs::write(&app, b"old").unwrap();
        let pending = prepare_in(&app, b"signed bytes").unwrap();
        let helper = pending.helper.to_path_buf();
        let payload = pending.payload.to_path_buf();
        assert!(helper_name(&helper));
        assert!(!helper_name(&app));
        assert!(!helper_name(&payload));
        assert_eq!(fs::read(&helper).unwrap(), b"old");
        for path in [&app, &helper, &payload] {
            assert!(File::options().write(true).open(path).is_err());
            assert!(fs::remove_file(path).is_err());
        }
        drop(pending);
        assert!(!helper.exists() && !payload.exists());
        assert_eq!(fs::read(&app).unwrap(), b"old");
    }

    #[test]
    fn verified_swap_and_rollback_on_disposable_files() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().canonicalize().unwrap().join("Audio & Żółć.exe");
        fs::write(&app, b"old").unwrap();
        let staged = create(app.with_extension("tmp"), &b"new"[..]).unwrap();
        let backup = create(app.with_extension("bak"), File::open(&app).unwrap()).unwrap();
        assert!(create(staged.to_path_buf(), &b"tamper"[..]).is_err());
        let old = Sha256::digest(b"old").into();
        let new = Sha256::digest(b"new").into();
        assert!(verified(&staged, old, true).is_err());
        assert_eq!(fs::read(&app).unwrap(), b"old");
        replace(&verified(&staged, new, true).unwrap(), &app).unwrap();
        assert_eq!(fs::read(&app).unwrap(), b"new");
        replace(&verified(&backup, old, true).unwrap(), &app).unwrap();
        assert_eq!(fs::read(&app).unwrap(), b"old");
    }
}
