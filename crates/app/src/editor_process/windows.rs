//! A single duplex pipe, connected entirely in the recorder. The editor
//! inherits the client as stdin. Neither process publishes an endpoint.
use std::cell::Cell;
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile,
    WriteFile,
};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, SetStdHandle};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, GetNamedPipeInfo, PIPE_REJECT_REMOTE_CLIENTS, PIPE_SERVER_END, PIPE_TYPE_MESSAGE,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use super::{Process, SAVE_TIMEOUT};

const EDITOR: &str = "--ar-take-editor";

pub fn is_editor() -> bool {
    env::args_os().nth(1).is_some_and(|arg| arg == EDITOR)
}

/// Both plug-in hosts need Windows and user data directories. Never forward
/// the recorder's other environment variables or its standard streams.
pub fn command() -> io::Result<Command> {
    let exe = env::current_exe()?;
    let mut command = Command::new(&exe);
    if let Some(dir) = exe.parent() {
        command.current_dir(dir);
    }
    command
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "SystemRoot",
        "SystemDrive",
        "WINDIR",
        "PATH",
        "ProgramData",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
        "CommonProgramFiles(x86)",
        "CommonProgramW6432",
        "PUBLIC",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    Ok(command)
}

pub(super) fn allow_activation(process: &Process) {
    // SAFETY: this is our live child. Windows decides if the recorder can
    // delegate its foreground rights in response to the user's action.
    unsafe { AllowSetForegroundWindow(process.0.id()) };
}

pub(super) fn launch(peer: Socket) -> io::Result<Process> {
    let process = Process(editor_command(peer)?.arg(EDITOR).spawn()?);
    allow_activation(&process);
    Ok(process)
}

pub(super) fn editor_command(peer: Socket) -> io::Result<Command> {
    let mut command = command()?;
    let null = File::options().read(true).write(true).open(r"\\.\NUL")?;
    command
        .env("GPUI_DISABLE_DIRECT_COMPOSITION", "1")
        .stdin(peer.pipe)
        .stdout(null);
    Ok(command)
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: unnamed manual-reset event, no inherited handles or pointers.
    let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: ownership of the new event transfers to this handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(super) struct Socket {
    pipe: OwnedHandle,
    // All copies observe shutdown, even if it races the start of an I/O.
    closed: Arc<OwnedHandle>,
    read_deadline: Cell<Option<Instant>>,
}

enum Transfer<'a> {
    Read(&'a mut [u8]),
    Write(&'a [u8]),
}

impl Socket {
    fn new(pipe: OwnedHandle) -> io::Result<Self> {
        Ok(Self {
            pipe,
            closed: Arc::new(event()?),
            read_deadline: Cell::new(None),
        })
    }

    pub(super) fn pair() -> io::Result<(Self, Self)> {
        let name: Vec<_> = format!(r"\\.\pipe\ar-editor-{}", Uuid::new_v4())
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: name is NUL terminated. First and only instance, local
        // clients only. If anyone races our own open, that open must fail.
        let server = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                null(),
            )
        };
        if server == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a new owned handle.
        let server = unsafe { OwnedHandle::from_raw_handle(server) };
        // SAFETY: same live name and server. Opening the client connects it
        // immediately, before any control traffic or child launch.
        let client = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        if client == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a new owned handle.
        let client = unsafe { OwnedHandle::from_raw_handle(client) };
        Ok((Self::new(server)?, Self::new(client)?))
    }

    pub(super) fn inherited() -> io::Result<Self> {
        unsafe extern "C" {
            fn _dup2(from: i32, to: i32) -> i32;
            fn _get_osfhandle(fd: i32) -> isize;
        }
        // SAFETY: this runs before any worker or plug-in starts. Verify the
        // inherited pipe and take a private, non-inheritable duplicate.
        let pipe = unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE);
            let mut flags = 0;
            if GetNamedPipeInfo(input, &raw mut flags, null_mut(), null_mut(), null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            // Expect the byte-mode client, never a shell's stdin read end.
            if flags & (PIPE_SERVER_END | PIPE_TYPE_MESSAGE) != 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if SetHandleInformation(input, HANDLE_FLAG_INHERIT, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
            BorrowedHandle::borrow_raw(input).try_clone_to_owned()?
        };
        // SAFETY: stdout is our read/write NUL handle. Replace both the C
        // runtime descriptor and Win32 stdin before a plug-in can use them.
        if unsafe { _dup2(1, 0) != 0 || SetStdHandle(STD_INPUT_HANDLE, _get_osfhandle(0) as HANDLE) == 0 } {
            return Err(io::Error::other("Could not detach the editor control pipe."));
        }
        Self::new(pipe)
    }

    pub(super) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            pipe: self.pipe.try_clone()?,
            closed: self.closed.clone(),
            read_deadline: Cell::new(None),
        })
    }

    pub(super) fn shutdown(&self) {
        // SAFETY: all workers retain this manual-reset event until they exit.
        unsafe { SetEvent(self.closed.as_raw_handle()) };
    }

    pub(super) fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let deadline = match timeout {
            Some(timeout) => Some(
                Instant::now()
                    .checked_add(timeout)
                    .ok_or(io::ErrorKind::InvalidInput)?,
            ),
            None => None,
        };
        self.read_deadline.set(deadline);
        Ok(())
    }

    fn transfer(&self, transfer: Transfer<'_>) -> io::Result<usize> {
        let pipe = self.pipe.as_raw_handle();
        let closed = self.closed.as_raw_handle();
        // SAFETY: the event stays open through the operation.
        if unsafe { WaitForSingleObject(closed, 0) } == WAIT_OBJECT_0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let timeout = match transfer {
            Transfer::Write(_) => SAVE_TIMEOUT.as_millis() as u32,
            Transfer::Read(_) => match self.read_deadline.get() {
                Some(end) => end
                    .checked_duration_since(Instant::now())
                    .ok_or(io::ErrorKind::TimedOut)?
                    .as_millis() as u32,
                None => INFINITE,
            },
        };
        let done = event()?;
        let mut operation = OVERLAPPED {
            hEvent: done.as_raw_handle(),
            ..Default::default()
        };
        let op = &raw mut operation;
        let mut count = 0;
        // SAFETY: the pipe, buffer and operation all remain valid through
        // completion, including the cancellation path below.
        let started = unsafe {
            match transfer {
                Transfer::Read(buf) => ReadFile(pipe, buf.as_mut_ptr(), buf.len() as u32, null_mut(), op),
                Transfer::Write(buf) => WriteFile(pipe, buf.as_ptr(), buf.len() as u32, null_mut(), op),
            }
        };
        if started == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            let events = [closed, done.as_raw_handle()];
            // SAFETY: each pending operation has a distinct completion event.
            let result = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, timeout) };
            if result != WAIT_OBJECT_0 + 1 {
                let error = match result {
                    WAIT_OBJECT_0 => io::ErrorKind::BrokenPipe.into(),
                    WAIT_TIMEOUT => io::ErrorKind::TimedOut.into(),
                    _ => io::Error::last_os_error(),
                };
                // SAFETY: cancellation may race completion. Always drain the
                // request before releasing the stack OVERLAPPED and buffer.
                unsafe {
                    CancelIoEx(pipe, op);
                    GetOverlappedResult(pipe, op, &raw mut count, 1);
                }
                return Err(error);
            }
        }
        // SAFETY: the operation completed synchronously or signalled done.
        if unsafe { GetOverlappedResult(pipe, op, &raw mut count, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(count as usize)
    }
}

impl Read for &Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.transfer(Transfer::Read(buf)) {
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            other => other,
        }
    }
}

impl Write for &Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.transfer(Transfer::Write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    #[test]
    fn hosts_keep_windows_directories_and_only_the_editor_disables_composition() {
        let render = command().unwrap();
        assert_eq!(render.get_program(), env::current_exe().unwrap());
        for key in ["SystemRoot", "PATH", "LOCALAPPDATA", "CommonProgramFiles"] {
            if let Some(value) = env::var_os(key) {
                assert!(
                    render
                        .get_envs()
                        .any(|(k, v)| k.eq_ignore_ascii_case(key) && v == Some(&value))
                );
            }
        }
        let flag = "GPUI_DISABLE_DIRECT_COMPOSITION";
        assert!(!render.get_envs().any(|(key, _)| key == flag));
        let (_control, peer) = Socket::pair().unwrap();
        let editor = editor_command(peer).unwrap();
        assert!(
            editor
                .get_envs()
                .any(|(key, value)| key == flag && value == Some("1".as_ref()))
        );
    }

    #[test]
    fn timeout_drains_only_the_pending_read() {
        let (reader, writer) = Socket::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let mut byte = [0];
        assert_eq!((&reader).read_exact(&mut byte).unwrap_err().kind(), io::ErrorKind::TimedOut);
        reader.set_read_timeout(Some(SAVE_TIMEOUT)).unwrap();
        (&writer).write_all(b"x").unwrap();
        (&reader).read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"x");
    }

    #[test]
    fn shutdown_wakes_idle_reader_and_blocked_writer() {
        let (socket, _peer) = Socket::pair().unwrap();
        let reader = socket.try_clone().unwrap();
        let writer = socket.try_clone().unwrap();
        let (tx, rx) = mpsc::channel();
        let other = tx.clone();
        thread::spawn(move || {
            tx.send((&reader).read_exact(&mut [0])).unwrap();
        });
        thread::spawn(move || {
            other.send((&writer).write_all(&vec![0; 1024 * 1024])).unwrap();
        });
        assert!(matches!(rx.recv_timeout(Duration::from_millis(30)), Err(mpsc::RecvTimeoutError::Timeout)));
        socket.shutdown();
        for _ in 0..2 {
            let result = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        }
    }
}
