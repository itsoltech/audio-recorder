//! One duplex socket per processor. A request owns the socket through the
//! entire reply, including any PCM or settings. Only an explicit OPEN error
//! allows the same session to continue.
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use base64::prelude::{BASE64_STANDARD, Engine as _};

use super::{Events, Helper, MAX_VST_STATE_LEN, VstPlugin, response, spawn, stopped};

#[cfg(test)]
mod tests;

const BLOCK: usize = 512;
const POLL: u32 = 0;
const OPEN: u32 = 513;
const CLOSE: u32 = 514;
const RESET: u32 = 515;
const PAUSE: u32 = 516;
const QUIT: u32 = 517;

#[derive(Clone, Copy)]
enum Operation {
    Open,
    Close,
    Playback,
}

pub struct LiveHost {
    label: String,
    socket: UnixStream,
    serial: Mutex<()>,
    latency: AtomicU32,
    stopped: Arc<AtomicBool>,
    abort: mpsc::Sender<()>,
}

impl LiveHost {
    pub fn launch(plugin: &VstPlugin, cancel: &AtomicBool) -> Result<Self, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled.".into());
        }
        let (socket, peer) = UnixStream::pair().map_err(|e| e.to_string())?;
        let helper = spawn(plugin, None, OwnedFd::from(peer).into())?;
        Self::connect(helper, socket, cancel)
    }

    fn connect(helper: Helper, socket: UnixStream, cancel: &AtomicBool) -> Result<Self, String> {
        // Short kernel timeouts let us check cancellation even halfway
        // through a header. The deadline covers the entire exchange.
        let tick = Some(Duration::from_millis(40));
        socket
            .set_read_timeout(tick)
            .and_then(|()| socket.set_write_timeout(tick))
            .map_err(|e| e.to_string())?;
        let mut hello = Packet::new(&socket, Duration::from_secs(90), cancel);
        let result = hello.ack();
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled.".into());
        }
        if let Err(failure) = result {
            // Before live mode starts, the helper reports load errors via
            // the same JSON response file as an offline render.
            if matches!(&failure, Failure::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof) {
                response(&helper)?;
            }
            return Err(failure.message(&helper.label));
        }
        let latency = AtomicU32::new(hello.latency);
        let label = helper.label.clone();
        let cleanup = socket.try_clone().map_err(|e| e.to_string())?;
        let (abort, finish) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let exited = Arc::clone(&stopped);
        // After launch only this worker waits for the child or removes files.
        thread::Builder::new()
            .name("vst3-cleanup".into())
            .spawn(move || supervise(helper, &cleanup, &finish, &exited))
            .map_err(|e| e.to_string())?;
        let host = Self {
            label,
            socket,
            serial: Mutex::new(()),
            latency,
            stopped,
            abort,
        };
        if cancel.load(Ordering::Acquire) {
            host.terminate();
            return Err("Cancelled.".into());
        }
        Ok(host)
    }

    pub fn latency(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Also interrupts an outstanding command without taking its lock.
    pub fn terminate(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            let _ = self.socket.shutdown(Shutdown::Both);
            let _ = self.abort.send(());
        }
    }

    fn exchange<T>(&self, op: Operation, run: impl FnOnce(&mut Packet) -> Result<T, Failure>) -> Result<T, String> {
        let _guard = self.serial.lock().map_err(|_| {
            self.terminate();
            stopped(&self.label)
        })?;
        if self.is_stopped() {
            return Err(stopped(&self.label));
        }
        let timeout = match op {
            Operation::Open | Operation::Close => Duration::from_secs(20),
            Operation::Playback => Duration::from_millis(1500),
        };
        let mut packet = Packet::new(&self.socket, timeout, &self.stopped);
        match run(&mut packet) {
            Ok(_) if self.is_stopped() => Err(stopped(&self.label)),
            Ok(value) => {
                self.latency.store(packet.latency, Ordering::Relaxed);
                Ok(value)
            }
            Err(error) => {
                if !matches!((op, &error), (Operation::Open, Failure::Host(_))) {
                    // Invalidate before unlocking. A late reply must never
                    // be consumed by the next caller.
                    self.terminate();
                }
                Err(error.message(&self.label))
            }
        }
    }

    pub fn open(&self) -> Result<(), String> {
        self.exchange(Operation::Open, |p| p.send(&OPEN.to_le_bytes()))
    }

    pub fn close(&self) -> Result<(), String> {
        self.exchange(Operation::Close, |p| p.send(&CLOSE.to_le_bytes()))
    }

    pub fn poll(&self) -> Result<Events, String> {
        self.exchange(Operation::Playback, |p| {
            p.send(&POLL.to_le_bytes())?;
            let flags = p.number()?;
            if flags & !0b1111 != 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid VST3 editor response.").into());
            }
            let state = if flags & 2 != 0 {
                let state = p.text(MAX_VST_STATE_LEN)?;
                if BASE64_STANDARD.decode(&state).is_err() {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid VST3 settings.").into());
                }
                Some(state)
            } else {
                None
            };
            Ok(Events {
                open: flags & 1 != 0,
                state,
                toggle: flags & 4 != 0,
                has_editor: flags & 8 != 0,
            })
        })
    }

    pub fn reset(&self, frame: u64) -> Result<(), String> {
        let mut bytes = [0; 12];
        bytes[..4].copy_from_slice(&RESET.to_le_bytes());
        bytes[4..].copy_from_slice(&frame.to_le_bytes());
        self.exchange(Operation::Playback, |p| p.send(&bytes))
    }

    pub fn pause(&self) -> Result<(), String> {
        self.exchange(Operation::Playback, |p| p.send(&PAUSE.to_le_bytes()))
    }

    pub fn process(&self, pcm: &mut [f32]) -> Result<(), String> {
        if !pcm.len().is_multiple_of(2) || pcm.iter().any(|x| !x.is_finite()) {
            return Err("Invalid stereo audio for the VST3 host.".into());
        }
        if pcm.is_empty() {
            return Ok(());
        }
        self.exchange(Operation::Playback, |p| {
            let mut bytes = [0; 4 + BLOCK * 8];
            for block in pcm.chunks_mut(BLOCK * 2) {
                let n = (block.len() / 2) as u32;
                let packet = &mut bytes[..4 + size_of_val(block)];
                packet[..4].copy_from_slice(&n.to_le_bytes());
                for (out, sample) in packet[4..].as_chunks_mut::<4>().0.iter_mut().zip(block.iter()) {
                    *out = sample.to_le_bytes();
                }
                p.send(packet)?;
                let output = &mut packet[4..];
                p.read_exact(output)?;
                for (out, bytes) in block.iter_mut().zip(output.as_chunks::<4>().0) {
                    let value = f32::from_le_bytes(*bytes);
                    if !value.is_finite() {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid VST3 audio sample.").into());
                    }
                    *out = value;
                }
            }
            Ok(())
        })
    }
}

fn supervise(mut helper: Helper, socket: &UnixStream, finish: &mpsc::Receiver<()>, stopped: &AtomicBool) {
    loop {
        match finish.recv_timeout(Duration::from_secs(1)) {
            Ok(()) => return, // Forced termination, possibly mid-packet.
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Reap a crash even while the transport and editor are idle.
                if !matches!(helper.child.try_wait(), Ok(None)) {
                    stopped.store(true, Ordering::Release);
                    return;
                }
            }
        }
    }

    // The last sender disappeared, so there is no exchange in flight.
    let mut packet = Packet::new(socket, Duration::from_millis(400), stopped);
    let _ = packet.send(&QUIT.to_le_bytes());
    while Instant::now() < packet.deadline && matches!(helper.child.try_wait(), Ok(None)) {
        thread::sleep(Duration::from_millis(10));
    }
    // Helper::drop kills and reaps a process stuck in teardown.
}

enum Failure {
    Host(String),
    Io(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl Failure {
    fn message(&self, label: &str) -> String {
        match self {
            Self::Host(text) => format!("{text} ({label})"),
            Self::Io(e) if e.kind() == io::ErrorKind::TimedOut => {
                format!("{label} did not respond. Bypass it or retry.")
            }
            Self::Io(e) if e.kind() == io::ErrorKind::InvalidData => format!("{e} ({label})"),
            Self::Io(_) => stopped(label),
        }
    }
}

struct Packet<'a> {
    socket: &'a UnixStream,
    deadline: Instant,
    cancel: &'a AtomicBool,
    latency: u32,
}

impl<'a> Packet<'a> {
    fn new(socket: &'a UnixStream, timeout: Duration, cancel: &'a AtomicBool) -> Self {
        Self {
            socket,
            deadline: Instant::now() + timeout,
            cancel,
            latency: 0,
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        self.write_all(bytes)?;
        self.ack()
    }

    fn ack(&mut self) -> Result<(), Failure> {
        let latency = self.number()?;
        if latency == u32::MAX {
            return Err(Failure::Host(self.text(4096)?));
        }
        self.latency = latency;
        Ok(())
    }

    fn number(&mut self) -> io::Result<u32> {
        let mut bytes = [0; 4];
        self.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn text(&mut self, max: usize) -> io::Result<String> {
        let len = self.number()? as usize;
        if len > max {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Oversized VST3 response."));
        }
        let mut bytes = vec![0; len];
        self.read_exact(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid VST3 response."))
    }

    fn retry(&self, mut transfer: impl FnMut(&UnixStream) -> io::Result<usize>) -> io::Result<usize> {
        loop {
            if self.cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match transfer(self.socket) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                Ok(_) if Instant::now() >= self.deadline => return Err(io::ErrorKind::TimedOut.into()),
                result => return result,
            }
        }
    }
}

// Retry individual system calls, never a partial read_exact/write_all.
impl Read for Packet<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.retry(|mut socket| socket.read(buf))
    }
}

impl Write for Packet<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.retry(|mut socket| socket.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
