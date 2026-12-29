//! Only the recorder opens the output device. Its process is already
//! excluded by system-audio taps, including taps created before the editor.
//! The socket ends at a producer thread. No IPC runs in the audio callback.
use super::{Decoder, Request, Segment, Shared, output};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

const BLOCK: usize = 480;
const END: u32 = u32::MAX;
const FAILED: u32 = u32::MAX - 1;
const TIMEOUT: Duration = Duration::from_secs(3);

#[cfg(test)]
mod tests;

static SOCKET: OnceLock<UnixStream> = OnceLock::new();
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub fn install(socket: UnixStream) -> io::Result<()> {
    socket.set_read_timeout(Some(TIMEOUT))?;
    socket.set_write_timeout(Some(TIMEOUT))?;
    SOCKET
        .set(socket)
        .map_err(|_| io::ErrorKind::AlreadyExists.into())
}

pub fn select(serial: u64) {
    SERIAL.store(serial, Ordering::Release);
}

pub(super) fn selected() -> Option<u64> {
    SOCKET.get().map(|_| SERIAL.load(Ordering::Acquire))
}

// A control message grants the output to a particular playback. Changing
// the grant silences the old callback even if its decoder is blocked.
#[derive(Default)]
struct Grant {
    serial: u64,
    playing: Option<Arc<Shared>>,
}

impl Grant {
    fn select(&mut self, serial: u64) {
        if let Some(previous) = self.playing.take() {
            previous.stop.store(true, Ordering::Release);
        }
        self.serial = serial;
    }
}

pub struct Output {
    grant: Arc<Mutex<Grant>>,
    socket: UnixStream,
}

impl Output {
    pub fn new(socket: UnixStream) -> io::Result<Self> {
        socket.set_write_timeout(Some(TIMEOUT))?;
        let grant = Arc::<Mutex<Grant>>::default();
        let state = grant.clone();
        let mut connection = socket.try_clone()?;
        thread::Builder::new()
            .name("ar-editor-output".into())
            .spawn(move || {
                while serve(&mut connection, &state).is_ok() {}
                let _ = connection.shutdown(Shutdown::Both);
            })?;
        Ok(Self { grant, socket })
    }

    pub fn allow(&self, serial: u64) {
        self.grant
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .select(serial);
    }

    pub fn stop(&self) {
        self.allow(0);
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stop();
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

fn number(reader: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn serve(socket: &mut UnixStream, grant: &Mutex<Grant>) -> io::Result<()> {
    socket.set_read_timeout(None)?;
    let mut bytes = [0; 8];
    socket.read_exact(&mut bytes)?;
    let serial = u64::from_le_bytes(bytes);
    // Control and audio travel over different sockets. Wait briefly for
    // the matching play command without holding up either UI.
    let deadline = Instant::now() + Duration::from_secs(1);
    let shared = Arc::new(Shared::new(Request::preview(0, None)));
    loop {
        {
            let mut state = grant.lock().map_err(|_| io::ErrorKind::BrokenPipe)?;
            if state.serial == serial && serial != 0 {
                state.playing = Some(shared.clone());
                break;
            }
        }
        if Instant::now() >= deadline {
            return socket.write_all(&END.to_le_bytes());
        }
        thread::sleep(Duration::from_millis(2));
    }
    let Ok((_stream, rate, mut producer)) = output(&shared, true) else {
        return socket.write_all(&FAILED.to_le_bytes());
    };
    socket.write_all(&rate.to_le_bytes())?;
    socket.set_read_timeout(Some(Duration::from_secs(30)))?;
    let result = receive(socket, &shared, &mut producer);
    shared.stop.store(true, Ordering::Release);
    result
}

fn receive(socket: &mut UnixStream, shared: &Shared, producer: &mut rtrb::Producer<[f32; 2]>) -> io::Result<()> {
    let mut bytes = [0; BLOCK * 8];
    let mut frames = [[0.; 2]; BLOCK];
    loop {
        let n = number(socket)?;
        if n == END {
            return Ok(());
        }
        let n = n as usize;
        if n > BLOCK {
            return Err(io::ErrorKind::InvalidData.into());
        }
        socket.read_exact(&mut bytes[..n * 8])?;
        for (frame, raw) in frames[..n]
            .iter_mut()
            .flatten()
            .zip(bytes[..n * 8].as_chunks::<4>().0)
        {
            let sample = f32::from_le_bytes(*raw);
            if !sample.is_finite() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            *frame = sample;
        }
        let mut ack = [0; 8];
        if shared.stop.load(Ordering::Acquire) {
            ack[..4].copy_from_slice(&END.to_le_bytes());
        } else {
            let sent = if n == 0 { 0 } else { producer.push_partial_slice(&frames[..n]).0.len() };
            let queued = producer.buffer().capacity() - producer.slots();
            ack[..4].copy_from_slice(&(sent as u32).to_le_bytes());
            ack[4..].copy_from_slice(&(queued as u32).to_le_bytes());
        }
        socket.write_all(&ack)?;
    }
}

pub(super) fn play(serial: u64, decoder: &mut dyn Decoder, shared: &Shared) -> Result<(), String> {
    // Playback::spawn holds the same gate for every editor preview, so a
    // replacement cannot consume a previous preview's acknowledgement.
    let mut socket = SOCKET.get().ok_or("Missing editor audio connection.")?;
    exchange(&mut socket, serial, decoder, shared).unwrap_or_else(|e| {
        let _ = socket.shutdown(Shutdown::Both);
        Err(format!("Lost the audio connection. Reopen this recording. {e}"))
    })
}

fn exchange(
    socket: &mut &UnixStream,
    serial: u64,
    decoder: &mut dyn Decoder,
    shared: &Shared,
) -> io::Result<Result<(), String>> {
    socket.write_all(&serial.to_le_bytes())?;
    let rate = number(socket)?;
    if rate == FAILED {
        return Ok(Err("Cannot open the audio output.".into()));
    }
    if rate == END {
        return Ok(Ok(()));
    }
    let request = shared
        .transport()
        .request
        .take()
        .expect("initial preview request");
    let mut segment = Segment::new(request, rate);
    let mut pcm = Vec::new();
    let mut packet = [0; 4 + BLOCK * 8];
    let mut failed = request.start > 0 && !decoder.seek(request.start);
    while !shared.stop.load(Ordering::Acquire) && !failed {
        if !segment.ended && segment.pending.len() == segment.offset {
            segment.fill(decoder, &mut pcm);
            failed = decoder.failed();
            if failed || shared.stop.load(Ordering::Acquire) {
                break;
            }
        }
        let n = ((segment.pending.len() - segment.offset) / 2).min(BLOCK);
        packet[..4].copy_from_slice(&(n as u32).to_le_bytes());
        for (bytes, sample) in packet[4..4 + n * 8]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&segment.pending[segment.offset..])
        {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        socket.write_all(&packet[..4 + n * 8])?;
        let sent = number(socket)?;
        let queued = u64::from(number(socket)?);
        if sent == END {
            break;
        }
        if sent as usize > n || queued > segment.written + u64::from(sent) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        segment.offset += sent as usize * 2;
        segment.written += u64::from(sent);
        shared.transport().position = segment.position(queued);
        if segment.ended && segment.pending.len() == segment.offset && queued == 0 {
            break;
        }
        // Preroll and resampler warmup may produce no audio for several
        // packets. Only wait for a full queue or for the final drain.
        if (sent as usize) < n || (n == 0 && segment.ended) {
            thread::sleep(Duration::from_millis(4));
        }
    }
    socket.write_all(&END.to_le_bytes())?;
    Ok(if failed {
        Err(decoder
            .error()
            .unwrap_or_else(|| "Cannot decode the recording.".into()))
    } else {
        Ok(())
    })
}
