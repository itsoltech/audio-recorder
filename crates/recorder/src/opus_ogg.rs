use std::fs::File;
use std::io::{self, BufWriter};

use ogg::writing::{PacketWriteEndInfo, PacketWriter};

use crate::Encoder;

const FRAME: usize = 960; // 20 ms at 48 kHz

pub struct OpusEncoder {
    writer: PacketWriter<'static, BufWriter<File>>,
    encoder: opus::Encoder,
    channels: usize,
    serial: u32,
    pending: Vec<f32>,
    packet: Vec<u8>,
    pre_skip: usize,
    granule: u64,
    packets_since_page: usize,
}

fn err<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::other(e.to_string())
}

impl OpusEncoder {
    pub fn new(w: BufWriter<File>, channels: u16, bitrate_kbps: u16) -> io::Result<Self> {
        let ch = if channels == 1 { opus::Channels::Mono } else { opus::Channels::Stereo };
        let mut encoder = opus::Encoder::new(48_000, ch, opus::Application::Audio).map_err(err)?;
        let bitrate = i32::from(bitrate_kbps.clamp(16, 256)) * 1000;
        encoder.set_bitrate(opus::Bitrate::Bits(bitrate)).map_err(err)?;
        let pre_skip = encoder.get_lookahead().map_err(err)? as usize;
        let serial = rand_serial();
        let mut writer = PacketWriter::new(w);

        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.push(1);
        head.push(channels as u8);
        head.extend_from_slice(&(pre_skip as u16).to_le_bytes());
        head.extend_from_slice(&48_000u32.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes());
        head.push(0);
        writer
            .write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(err)?;
        let vendor = b"audio-recorder";
        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes());
        writer
            .write_packet(tags, serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(err)?;
        Ok(Self {
            writer,
            encoder,
            channels: channels as usize,
            serial,
            pending: Vec::with_capacity(FRAME * 4),
            packet: vec![0u8; 4000],
            pre_skip,
            granule: 0,
            packets_since_page: 0,
        })
    }

    fn encode_frame(&mut self, frame: &[f32], real_frames: usize, end: PacketWriteEndInfo) -> io::Result<()> {
        let n = self
            .encoder
            .encode_float(frame, &mut self.packet)
            .map_err(err)?;
        self.granule += real_frames as u64;
        self.packets_since_page += 1;
        // A page per second keeps the file playable after a crash.
        let end = if matches!(end, PacketWriteEndInfo::NormalPacket) && self.packets_since_page >= 50 {
            PacketWriteEndInfo::EndPage
        } else {
            end
        };
        if !matches!(end, PacketWriteEndInfo::NormalPacket) {
            self.packets_since_page = 0;
        }
        self.writer
            .write_packet(self.packet[..n].to_vec(), self.serial, end, self.granule)
            .map_err(err)
    }
}

fn rand_serial() -> u32 {
    uuid::Uuid::new_v4().as_u128() as u32
}

impl Encoder for OpusEncoder {
    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.pending.extend_from_slice(samples);
        let len = FRAME * self.channels;
        while self.pending.len() >= len {
            let frame: Vec<f32> = self.pending.drain(..len).collect();
            self.encode_frame(&frame, FRAME, PacketWriteEndInfo::NormalPacket)?;
        }
        Ok(())
    }

    fn checkpoint(&mut self) -> io::Result<()> {
        use std::io::Write;
        self.writer.inner_mut().flush()
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        use std::io::Write;
        let len = FRAME * self.channels;
        // Granules count decoded frames, including the initial codec delay.
        // Flush that delay with silence, even when it needs another packet.
        // Only the final packet can have its padding trimmed by the granule.
        let mut remaining = self.pending.len() / self.channels + self.pre_skip;
        let mut last = std::mem::take(&mut self.pending);
        last.resize(len, 0.0);
        while remaining > FRAME {
            self.encode_frame(&last, FRAME, PacketWriteEndInfo::NormalPacket)?;
            last.fill(0.0);
            remaining -= FRAME;
        }
        self.encode_frame(&last, remaining, PacketWriteEndInfo::EndStream)?;
        let mut inner = self.writer.into_inner();
        inner.flush()?;
        inner.get_ref().sync_all()
    }
}
