//! A one-byte command and length-prefixed JSON. No listening socket, file
//! names or process IDs are used for rendezvous. Audio has its own socket.
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;

use ar_library::edits::Timeline;
use ar_library::{RecordingEntry, ThemePref};
use uuid::Uuid;

use super::SAVE_TIMEOUT;

const MAX_SAVE: usize = 32 * 1024 * 1024;
const OPEN: u8 = 1;
const UPDATE: u8 = 2;
const ACTIVATE: u8 = 3;
const STOP: u8 = 4;
const SAVED: u8 = 5;
const PLAY: u8 = 6;
const SAVE: u8 = 7;

pub(super) const FROM_RECORDER: &[u8] = &[UPDATE, ACTIVATE, STOP, SAVED];
pub(super) const FROM_EDITOR: &[u8] = &[PLAY, SAVE];

pub(super) enum Message {
    Open(Box<RecordingEntry>, ThemePref),
    Update(Option<PathBuf>, ThemePref),
    Activate,
    Stop(u64),
    Saved(u64, Result<(), String>),
    Play(u64),
    Save(Vec<u8>),
}

fn check_length(tag: u8, len: usize) -> io::Result<()> {
    let limit = match tag {
        OPEN => 2 * MAX_SAVE,
        SAVE => MAX_SAVE,
        UPDATE | SAVED => 16 * 1024,
        ACTIVATE | STOP | PLAY => 32,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    if len > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Editor message is too large."));
    }
    Ok(())
}

impl Message {
    fn write(self, mut stream: impl Write) -> io::Result<()> {
        let (tag, body) = match self {
            Self::Open(entry, theme) => (OPEN, serde_json::to_vec(&(entry, theme))?),
            Self::Update(path, theme) => (UPDATE, serde_json::to_vec(&(path, theme))?),
            Self::Activate => (ACTIVATE, Vec::new()),
            Self::Stop(serial) => (STOP, serde_json::to_vec(&serial)?),
            Self::Saved(serial, result) => (SAVED, serde_json::to_vec(&(serial, result))?),
            Self::Play(serial) => (PLAY, serde_json::to_vec(&serial)?),
            Self::Save(bytes) => (SAVE, bytes),
        };
        check_length(tag, body.len())?;
        stream.write_all(&[tag])?;
        stream.write_all(&(body.len() as u32).to_le_bytes())?;
        stream.write_all(&body)
    }

    fn read(mut stream: &UnixStream, allowed: &[u8]) -> io::Result<Self> {
        let mut command = [0];
        stream.read_exact(&mut command)?;
        let [tag] = command;
        if !allowed.contains(&tag) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Idle editors can stay open indefinitely. Fail a stalled frame.
        stream.set_read_timeout(Some(SAVE_TIMEOUT))?;
        let mut length = [0; 4];
        stream.read_exact(&mut length)?;
        let len = u32::from_le_bytes(length) as usize;
        check_length(tag, len)?;
        let mut body = vec![0; len];
        stream.read_exact(&mut body)?;
        stream.set_read_timeout(None)?;
        Ok(match tag {
            OPEN => {
                let (entry, theme) = serde_json::from_slice(&body)?;
                Self::Open(entry, theme)
            }
            UPDATE => {
                let (path, theme) = serde_json::from_slice(&body)?;
                Self::Update(path, theme)
            }
            ACTIVATE if body.is_empty() => Self::Activate,
            STOP => Self::Stop(serde_json::from_slice(&body)?),
            SAVED => {
                let (serial, result) = serde_json::from_slice(&body)?;
                Self::Saved(serial, result)
            }
            PLAY => Self::Play(serde_json::from_slice(&body)?),
            SAVE => Self::Save(body),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        })
    }

    pub(super) fn initial(socket: &UnixStream) -> io::Result<(RecordingEntry, ThemePref)> {
        socket.set_read_timeout(Some(SAVE_TIMEOUT))?;
        let Self::Open(entry, theme) = Self::read(socket, &[OPEN])? else { unreachable!() };
        Ok((*entry, theme))
    }

    pub(super) fn save(serial: u64, project: Option<&Timeline>) -> Result<Self, String> {
        let body = serde_json::to_vec(&(serial, project)).map_err(|error| error.to_string())?;
        if body.len() > MAX_SAVE {
            return Err("The edit exceeds 32 MiB. Remove an effect and try again.".into());
        }
        Ok(Self::Save(body))
    }
}

pub(super) fn decode_save(body: &[u8]) -> io::Result<(u64, Option<Timeline>)> {
    let request: (u64, Option<Timeline>) = serde_json::from_slice(body)?;
    // Timeline recovers damaged effects when loading an old index.
    // Never silently commit that lossy recovery or unknown fields.
    if serde_json::to_vec(&request)? != body {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(request)
}

pub(super) struct Link {
    pub id: Uuid,
    socket: UnixStream,
    queue: async_channel::Sender<Message>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.queue.close();
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

impl Link {
    pub(super) fn start(
        socket: UnixStream,
        allowed: &'static [u8],
        mut receive: impl FnMut(Message) -> bool + Send + 'static,
    ) -> io::Result<Self> {
        socket.set_write_timeout(Some(SAVE_TIMEOUT))?;
        let reader = socket.try_clone()?;
        let writer = socket.try_clone()?;
        let (queue, outgoing) = async_channel::bounded::<Message>(16);
        thread::Builder::new()
            .name("editor-write".into())
            .spawn(move || {
                while let Ok(message) = outgoing.recv_blocking() {
                    if message.write(&writer).is_err() {
                        break;
                    }
                }
                let _ = writer.shutdown(Shutdown::Both);
            })?;
        let closed = queue.clone();
        thread::Builder::new()
            .name("editor-read".into())
            .spawn(move || {
                while let Ok(message) = Message::read(&reader, allowed) {
                    if !receive(message) {
                        break;
                    }
                }
                closed.close();
                let _ = reader.shutdown(Shutdown::Both);
            })?;
        Ok(Self {
            id: Uuid::new_v4(),
            socket,
            queue,
        })
    }

    pub(super) fn send(&self, message: Message) -> io::Result<()> {
        self.queue.try_send(message).map_err(|_| {
            // A wedged helper must not block the recorder or lose a control
            // message and continue to play against stale state.
            let _ = self.socket.shutdown(Shutdown::Both);
            io::ErrorKind::BrokenPipe.into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8], allowed: &[u8]) -> io::Result<Message> {
        let (mut writer, reader) = UnixStream::pair()?;
        writer.write_all(bytes)?;
        writer.shutdown(Shutdown::Write)?;
        Message::read(&reader, allowed)
    }

    #[test]
    fn reject_oversized_truncated_and_wrong_direction_before_parsing() {
        let oversized = [SAVE, 255, 255, 255, 255];
        let truncated = [SAVE, 8, 0, 0, 0, 0];
        let wrong_direction = [ACTIVATE, 0, 0, 0, 0];
        assert_eq!(read(&oversized, FROM_EDITOR).err().unwrap().kind(), io::ErrorKind::InvalidData);
        assert_eq!(read(&truncated, FROM_EDITOR).err().unwrap().kind(), io::ErrorKind::UnexpectedEof);
        assert!(read(&wrong_direction, FROM_EDITOR).is_err());
        assert!(matches!(read(&wrong_direction, FROM_RECORDER), Ok(Message::Activate)));
    }
}
