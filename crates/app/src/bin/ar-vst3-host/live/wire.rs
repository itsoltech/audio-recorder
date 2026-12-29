//! Strictly sequential, little-endian protocol on the private stdin socket.
//! Keep reads, writes and PCM conversion outside the plug-in lock.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;

use ar_library::edits::MAX_VST_STATE_LEN;
use vst3_host::AudioBuffers;

use super::{BLOCK, RATE, Result};

const POLL: u32 = 0;
const OPEN: u32 = 513;
const CLOSE: u32 = 514;
const RESET: u32 = 515;
const PAUSE: u32 = 516;
const QUIT: u32 = 517;
const FRAME_BYTES: usize = 2 * size_of::<f32>();
const ERROR_LIMIT: usize = 4096;

pub(super) enum Command<'a> {
    Poll,
    Process(&'a mut AudioBuffers),
    Open,
    Close,
    Reset(u64),
    Pause,
    Quit,
}

#[derive(Default)]
pub(super) struct Status {
    pub open: bool,
    pub state: Option<String>,
    pub toggle: bool,
    pub has_editor: bool,
}

impl Status {
    pub fn take(&mut self) -> Self {
        Self {
            open: self.open,
            state: self.state.take(),
            toggle: std::mem::take(&mut self.toggle),
            has_editor: self.has_editor,
        }
    }

    fn flags(&self) -> u32 {
        u32::from(self.open)
            | (u32::from(self.state.is_some()) << 1)
            | (u32::from(self.toggle) << 2)
            | (u32::from(self.has_editor) << 3)
    }
}

fn check_latency(latency: u32) -> Result<()> {
    // Same upper bound as the offline renderer. u32::MAX is reserved for errors.
    if latency > 60 * 48_000 {
        return Err("The plug-in reported over a minute of latency.".into());
    }
    Ok(())
}

fn decode(bytes: &[u8], audio: &mut AudioBuffers) -> Result<()> {
    let frames = bytes.len() / FRAME_BYTES;
    audio.block_size = frames;
    for channel in audio.inputs.iter_mut().chain(&mut audio.outputs) {
        channel.resize(frames, 0.0);
    }
    for (i, sample) in bytes.as_chunks::<4>().0.iter().enumerate() {
        let value = f32::from_le_bytes(*sample);
        if !value.is_finite() {
            return Err("The VST3 input contains invalid samples.".into());
        }
        audio.inputs[i % 2][i / 2] = value;
    }
    Ok(())
}

fn encode(audio: &AudioBuffers, bytes: &mut [u8]) -> Result<()> {
    for (i, sample) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let value = audio.outputs[i % 2][i / 2];
        if !value.is_finite() {
            return Err("The plug-in returned invalid samples.".into());
        }
        *sample = value.to_le_bytes();
    }
    Ok(())
}

pub(super) fn serve(
    socket: &mut UnixStream,
    initial_latency: u32,
    mut handle: impl FnMut(Command<'_>) -> Result<(u32, Status)>,
) -> Result<()> {
    let mut audio = AudioBuffers::new(2, 2, BLOCK, RATE);
    let mut packet = [0; 4 + BLOCK * FRAME_BYTES];
    check_latency(initial_latency)?;
    socket.write_all(&initial_latency.to_le_bytes())?;
    loop {
        let mut header = [0; 4];
        match socket.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        let code = u32::from_le_bytes(header);
        // Validate the entire reply before sending its latency header. There
        // is no way to signal an error mid-packet without losing framing.
        let reply = (|| -> Result<_> {
            let mut size = 4;
            let command = match code {
                POLL => Command::Poll,
                OPEN => Command::Open,
                CLOSE => Command::Close,
                PAUSE => Command::Pause,
                QUIT => Command::Quit,
                RESET => {
                    let mut position = [0; 8];
                    socket.read_exact(&mut position)?;
                    Command::Reset(u64::from_le_bytes(position))
                }
                n if n as usize <= BLOCK => {
                    size += n as usize * FRAME_BYTES;
                    socket.read_exact(&mut packet[4..size])?;
                    decode(&packet[4..size], &mut audio)?;
                    Command::Process(&mut audio)
                }
                _ => return Err("Invalid live VST3 command.".into()),
            };
            let (latency, status) = handle(command)?;
            check_latency(latency)?;
            packet[..4].copy_from_slice(&latency.to_le_bytes());
            if code == POLL {
                packet[4..8].copy_from_slice(&status.flags().to_le_bytes());
                if let Some(state) = status.state {
                    if state.len() > MAX_VST_STATE_LEN {
                        return Err("The VST3 settings are too large to save.".into());
                    }
                    packet[8..12].copy_from_slice(&(state.len() as u32).to_le_bytes());
                    return Ok((12, Some(state)));
                }
                size = 8;
            } else if size > 4 {
                encode(&audio, &mut packet[4..size])?;
            }
            Ok((size, None))
        })();
        match reply {
            Ok((size, state)) => {
                socket.write_all(&packet[..size])?;
                if let Some(state) = state {
                    socket.write_all(state.as_bytes())?;
                }
            }
            Err(error) => {
                let message = error.to_string();
                let bytes = &message.as_bytes()[..message.floor_char_boundary(ERROR_LIMIT)];
                socket.write_all(&u32::MAX.to_le_bytes())?;
                socket.write_all(&(bytes.len() as u32).to_le_bytes())?;
                socket.write_all(bytes)?;
                // A failed editor probe must not disable the processor.
                if code != OPEN {
                    return Err(error);
                }
            }
        }
        if code == QUIT {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Shutdown;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::*;

    type Server = JoinHandle<std::result::Result<(), String>>;

    fn connect(
        handle: impl FnMut(Command<'_>) -> Result<(u32, Status)> + Send + 'static,
    ) -> Result<(UnixStream, Server)> {
        let (mut client, mut socket) = UnixStream::pair()?;
        client.set_read_timeout(Some(Duration::from_secs(3)))?;
        let server = thread::spawn(move || serve(&mut socket, 23, handle).map_err(|e| e.to_string()));
        assert_eq!(number(&mut client)?, 23);
        Ok((client, server))
    }

    fn number(client: &mut UnixStream) -> Result<u32> {
        let mut bytes = [0; 4];
        client.read_exact(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn message(client: &mut UnixStream) -> Result<String> {
        let len = number(client)? as usize;
        assert!(len <= ERROR_LIMIT);
        let mut bytes = vec![0; len];
        client.read_exact(&mut bytes)?;
        Ok(String::from_utf8(bytes)?)
    }

    #[test]
    fn streams_variable_blocks_and_preserves_channel_order_across_resets() -> Result<()> {
        let frame = (1_u64 << 36) + 71;
        let mut playing = false;
        let (mut client, server) = connect(move |command| {
            match command {
                Command::Reset(start) => {
                    assert_eq!(start, frame);
                    playing = true;
                }
                Command::Process(block) => {
                    assert!(playing);
                    for i in 0..block.block_size {
                        block.outputs[0][i] = block.inputs[1][i] * 0.5;
                        block.outputs[1][i] = -block.inputs[0][i];
                    }
                }
                Command::Pause => playing = false,
                Command::Quit => assert!(!playing),
                _ => panic!("unexpected command"),
            }
            Ok((37, Status::default()))
        })?;
        for frames in [1, BLOCK, 7, BLOCK - 1] {
            client.write_all(&RESET.to_le_bytes())?;
            client.write_all(&frame.to_le_bytes())?;
            assert_eq!(number(&mut client)?, 37);
            client.write_all(&(frames as u32).to_le_bytes())?;
            let mut input = Vec::new();
            let mut expected = Vec::new();
            for i in 0..frames {
                let left = i as f32 + 0.25;
                let right = -(i as f32) - 0.75;
                input.extend(left.to_le_bytes());
                input.extend(right.to_le_bytes());
                expected.extend((right * 0.5).to_le_bytes());
                expected.extend((-left).to_le_bytes());
            }
            client.write_all(&input)?;
            assert_eq!(number(&mut client)?, 37);
            client.read_exact(&mut input)?;
            assert_eq!(input, expected);
            client.write_all(&PAUSE.to_le_bytes())?;
            assert_eq!(number(&mut client)?, 37);
        }
        client.write_all(&QUIT.to_le_bytes())?;
        assert_eq!(number(&mut client)?, 37);
        server.join().expect("server")?;
        Ok(())
    }

    #[test]
    fn poll_consumes_only_transient_events_and_eof_ends_an_open_session() -> Result<()> {
        let mut status = Status {
            has_editor: true,
            ..Status::default()
        };
        let (mut client, server) = connect(move |command| {
            match command {
                Command::Open => {
                    status.open = true;
                    status.toggle = true;
                }
                Command::Close => {
                    status.open = false;
                    status.state = Some("YQ==".into());
                }
                Command::Poll => return Ok((1, status.take())),
                _ => panic!("unexpected command"),
            }
            Ok((1, Status::default()))
        })?;
        for (command, flags) in [
            (OPEN, 0),
            (POLL, 13),
            (POLL, 9),
            (CLOSE, 0),
            (POLL, 10),
            (POLL, 8),
            (OPEN, 0),
        ] {
            client.write_all(&command.to_le_bytes())?;
            assert_eq!(number(&mut client)?, 1);
            if command == POLL {
                assert_eq!(number(&mut client)?, flags);
                if flags & 2 != 0 {
                    assert_eq!(message(&mut client)?, "YQ==");
                }
            }
        }
        drop(client);
        server.join().expect("server")?;
        Ok(())
    }

    #[test]
    fn editor_error_is_bounded_utf8_and_does_not_stop_audio() -> Result<()> {
        let (mut client, server) = connect(|command| {
            if matches!(command, Command::Open) {
                return Err("ź♪".repeat(ERROR_LIMIT).into());
            }
            Ok((0, Status::default()))
        })?;
        client.write_all(&OPEN.to_le_bytes())?;
        assert_eq!(number(&mut client)?, u32::MAX);
        assert_eq!(message(&mut client)?, "ź♪".repeat(ERROR_LIMIT / 5));
        client.write_all(&1_u32.to_le_bytes())?;
        client.write_all(&[0; FRAME_BYTES])?;
        let mut response = [1; FRAME_BYTES + 4];
        client.read_exact(&mut response)?;
        assert_eq!(response, [0; FRAME_BYTES + 4]);
        drop(client);
        server.join().expect("server")?;
        Ok(())
    }

    #[test]
    fn invalid_packets_never_send_a_partial_success() -> Result<()> {
        let invalid = f32::NAN.to_le_bytes().repeat(2);
        for (command, payload) in [
            (QUIT + 1, vec![]),
            (u32::MAX, vec![]),
            (RESET, vec![0; 7]),
            (1, invalid),
            (2, vec![0; FRAME_BYTES]),
            (1, vec![0; FRAME_BYTES]),
            (POLL, vec![]),
            (PAUSE, vec![]),
        ] {
            let (mut client, server) = connect(|request| {
                let mut status = Status::default();
                match request {
                    Command::Process(block) => block.outputs[1][0] = f32::INFINITY,
                    Command::Poll => status.state = Some("A".repeat(MAX_VST_STATE_LEN + 1)),
                    Command::Pause => return Ok((u32::MAX, status)),
                    _ => panic!("invalid command reached processor"),
                }
                Ok((0, status))
            })?;
            client.write_all(&command.to_le_bytes())?;
            client.write_all(&payload)?;
            client.shutdown(Shutdown::Write)?;
            assert_eq!(number(&mut client)?, u32::MAX);
            assert_ne!(message(&mut client)?, "");
            assert!(server.join().expect("server").is_err());
        }
        Ok(())
    }
}
