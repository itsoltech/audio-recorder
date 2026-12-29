use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use ar_engine::{SAMPLE_RATE, SourceShared, SourceWriter};
use ar_graph::ChannelSel;
use wasapi::{AudioClient, Direction, SampleType, StreamMode, WasapiError, WaveFormat};
use windows::Win32::Foundation::{E_POINTER, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{AUDCLNT_BUFFERFLAGS_SILENT, IAudioCaptureClient};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForMultipleObjects};
use windows::core::{Error, Owned};

use crate::watch::op;
use crate::{CaptureError, CaptureStream};

struct Loopback {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl CaptureStream for Loopback {
    fn is_alive(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| !worker.is_finished())
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        let _op = op("stopping WASAPI loopback");
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn open(pid: u32, include_tree: bool, shared: &Arc<SourceShared>) -> crate::Result<Box<dyn CaptureStream>> {
    let _op = op("starting WASAPI loopback");
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let shared = shared.clone();
    let (ready, started) = mpsc::sync_channel(0);
    let worker = thread::Builder::new()
        .name(format!("ar-loopback-{pid}"))
        .spawn(move || {
            if let Err(e) = run(pid, include_tree, &shared, &stopping, &ready) {
                tracing::warn!("WASAPI loopback for PID {pid}: {e}");
                let _ = ready.send(Err(CaptureError::Other(e.to_string())));
            }
        })
        .map_err(|e| CaptureError::Other(e.to_string()))?;

    // wasapi waits indefinitely for ActivateAudioInterfaceAsync. A late worker
    // cannot pass the rendezvous once this receiver has gone away.
    started
        .recv_timeout(Duration::from_secs(5))
        .map_err(|e| CaptureError::Other(format!("Starting WASAPI loopback: {e}")))??;
    Ok(Box::new(Loopback {
        stop,
        worker: Some(worker),
    }))
}

struct Mta;

impl Drop for Mta {
    fn drop(&mut self) {
        wasapi::deinitialize();
    }
}

fn run(
    pid: u32,
    include_tree: bool,
    shared: &Arc<SourceShared>,
    stop: &AtomicBool,
    ready: &mpsc::SyncSender<crate::Result<()>>,
) -> Result<(), WasapiError> {
    wasapi::initialize_mta().ok()?;
    let _mta = Mta;
    // Keep the process object alive across activation and wait for its exit
    // even when it produces no audio. For system capture this is our own PID.
    // SAFETY: OpenProcess returns a new handle owned by this worker.
    let process = unsafe { Owned::new(OpenProcess(PROCESS_SYNCHRONIZE, false, pid)?) };
    let mut client = AudioClient::new_application_loopback_client(pid, include_tree)?;
    // Process loopback has no mix format and reports a bogus buffer size.
    let format = WaveFormat::new(32, 32, &SampleType::Float, SAMPLE_RATE as usize, 2, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: 0,
    };
    client.initialize_client(&format, &Direction::Capture, &mode)?;
    let event = client.set_get_eventhandle()?;
    // wasapi 0.26 copies the data before returning the SILENT flag, even
    // when the packet has no readable data. Inspect the flag first below.
    // SAFETY: the initialized capture client and its service stay on this MTA.
    let capture = unsafe { client.as_iaudioclient().GetService::<IAudioCaptureClient>()? };
    client.start_stream()?;
    let result = if ready.send(Ok(())).is_ok() {
        let mut writer = shared.writer(SAMPLE_RATE, ChannelSel::Stereo { first: 0 });
        pump(&capture, &[*process, event.as_handle()], stop, &mut writer)
    } else {
        Ok(())
    };
    client.stop_stream()?;
    result.map_err(Into::into)
}

fn pump(
    capture: &IAudioCaptureClient,
    handles: &[HANDLE; 2],
    stop: &AtomicBool,
    writer: &mut SourceWriter,
) -> windows::core::Result<()> {
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: the process and event handles remain open for the entire loop.
        match unsafe { WaitForMultipleObjects(handles, false, 50) } {
            WAIT_OBJECT_0 => break,
            WAIT_TIMEOUT => continue,
            WAIT_FAILED => return Err(Error::from_thread()),
            _ => {}
        }
        while !stop.load(Ordering::Relaxed) {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
            // SAFETY: valid output pointers, one reader, no outstanding packet.
            unsafe { capture.GetBuffer(&raw mut data, &raw mut frames, &raw mut flags, None, None)? };
            if frames == 0 {
                break;
            }
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            // SAFETY: the client supplies interleaved stereo floats until ReleaseBuffer.
            let valid = unsafe { write_packet(data, frames, silent, |samples| writer.write(samples, 2)) };
            // SAFETY: release exactly the packet just acquired, even on invalid data.
            unsafe { capture.ReleaseBuffer(frames)? };
            if !valid {
                return Err(Error::from_hresult(E_POINTER));
            }
        }
    }
    Ok(())
}

/// Non-silent, non-null data must cover `frames` stereo floats until the call returns.
unsafe fn write_packet(data: *const u8, frames: u32, silent: bool, mut write: impl FnMut(&[f32])) -> bool {
    let mut len = frames as usize * 2;
    if silent {
        const SILENCE: [f32; 2048] = [0.0; 2048];
        while len > 0 {
            let n = len.min(SILENCE.len());
            write(&SILENCE[..n]);
            len -= n;
        }
    } else {
        #[expect(clippy::cast_ptr_alignment, reason = "alignment checked before taking the slice")]
        let samples = data.cast::<f32>();
        if samples.is_null() || !samples.is_aligned() {
            return false;
        }
        // SAFETY: the caller holds this packet and we checked pointer and alignment.
        write(unsafe { std::slice::from_raw_parts(samples, len) });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_packet_preserves_duration_without_reading_data() {
        let mut samples = Vec::new();
        // SAFETY: a silent packet needs no backing storage.
        assert!(unsafe { write_packet(std::ptr::null(), 1234, true, |s| samples.extend_from_slice(s)) });
        assert_eq!(samples, vec![0.0; 2468]);
    }

    #[test]
    fn stereo_packet_keeps_channel_order() {
        let input = [0.25_f32, -0.5, 0.0, 1.0];
        let mut samples = Vec::new();
        // SAFETY: input holds two stereo frames and lives through the call.
        assert!(unsafe { write_packet(input.as_ptr().cast(), 2, false, |s| samples.extend_from_slice(s)) });
        assert_eq!(samples, input);
    }

    #[test]
    fn non_silent_packet_requires_data() {
        // SAFETY: null is explicitly handled as an invalid packet.
        assert!(!unsafe { write_packet(std::ptr::null(), 1, false, |_| unreachable!()) });
    }
}
