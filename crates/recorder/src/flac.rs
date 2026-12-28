use std::fs::File;
use std::io::{self, BufWriter, Write};

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, StreamInfo};
use flacenc::config;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Fill, FrameBuf};

use crate::{Encoder, patch};

const BLOCK: usize = 4096;

pub struct FlacEncoder {
    w: BufWriter<File>,
    channels: usize,
    bits: usize,
    config: Verified<config::Encoder>,
    info: StreamInfo,
    framebuf: FrameBuf,
    pending: Vec<i32>,
    frame_number: usize,
    total: usize,
}

fn err<E: std::fmt::Debug>(e: E) -> io::Error {
    io::Error::other(format!("{e:?}"))
}

impl FlacEncoder {
    pub fn new(mut w: BufWriter<File>, channels: u16, bits: u16) -> io::Result<Self> {
        let channels = channels as usize;
        let bits = if bits == 16 { 16 } else { 24 };
        let config = config::Encoder::default().into_verified().map_err(err)?;
        let mut info = StreamInfo::new(48_000, channels, bits).map_err(err)?;
        info.set_block_sizes(BLOCK, BLOCK).map_err(err)?;
        w.write_all(b"fLaC")?;
        // Last-metadata-block flag + STREAMINFO type, then 24-bit length.
        w.write_all(&[0x80, 0, 0, 34])?;
        w.write_all(&streaminfo_bytes(&info)?)?;
        Ok(Self {
            w,
            channels,
            bits,
            config,
            info,
            framebuf: FrameBuf::with_size(channels, BLOCK).map_err(err)?,
            pending: Vec::with_capacity(BLOCK * channels * 2),
            frame_number: 0,
            total: 0,
        })
    }

    fn encode_block(&mut self, samples: &[i32]) -> io::Result<()> {
        let frames = samples.len() / self.channels;
        if frames != self.framebuf.size() {
            self.framebuf = FrameBuf::with_size(self.channels, frames.max(16)).map_err(err)?;
        }
        self.framebuf.fill_interleaved(samples).map_err(err)?;
        let frame = flacenc::encode_fixed_size_frame(&self.config, &self.framebuf, self.frame_number, &self.info)
            .map_err(err)?;
        self.info.update_frame_info(&frame);
        let mut sink = ByteSink::new();
        frame.write(&mut sink).map_err(err)?;
        self.w.write_all(sink.as_slice())?;
        self.frame_number += 1;
        self.total += frames;
        Ok(())
    }
}

fn streaminfo_bytes(info: &StreamInfo) -> io::Result<Vec<u8>> {
    let mut sink = ByteSink::new();
    info.write(&mut sink).map_err(err)?;
    Ok(sink.as_slice().to_vec())
}

impl Encoder for FlacEncoder {
    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        let scale = if self.bits == 16 { 32767.0 } else { 8_388_607.0 };
        self.pending.extend(
            samples
                .iter()
                .map(|s| (s.clamp(-1.0, 1.0) * scale).round() as i32),
        );
        let block = BLOCK * self.channels;
        while self.pending.len() >= block {
            let chunk: Vec<i32> = self.pending.drain(..block).collect();
            self.encode_block(&chunk)?;
        }
        Ok(())
    }

    fn checkpoint(&mut self) -> io::Result<()> {
        // Total sample count stays 0 ("unknown") until the end, which keeps
        // a partial file valid; frame sizes are refreshed.
        self.w.flush()
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        if !self.pending.is_empty() {
            let mut rest = std::mem::take(&mut self.pending);
            let min = 16 * self.channels;
            if rest.len() < min {
                rest.resize(min, 0);
            }
            self.encode_block(&rest)?;
        }
        // Fixed-block FLAC excludes the short final block when reporting
        // the minimum block size. Otherwise strict decoders expect variable
        // blocks with sample numbers instead of our frame numbers.
        self.info.set_block_sizes(BLOCK, BLOCK).map_err(err)?;
        self.info.set_total_samples(self.total);
        let bytes = streaminfo_bytes(&self.info)?;
        self.w.flush()?;
        patch(&mut self.w, 8, &bytes)?;
        self.w.flush()?;
        self.w.get_ref().sync_all()
    }
}
