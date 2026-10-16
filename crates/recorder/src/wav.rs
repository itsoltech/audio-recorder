use std::io::{self, BufWriter, Write};
use std::fs::File;

use crate::{Encoder, patch};

pub struct WavEncoder {
    w: BufWriter<File>,
    channels: u16,
    bits: u16,
    data_bytes: u64,
    scratch: Vec<u8>,
}

fn header(channels: u16, bits: u16, data_bytes: u32) -> Vec<u8> {
    let rate = 48_000u32;
    let block = u32::from(channels) * u32::from(bits) / 8;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36u32.saturating_add(data_bytes)).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&channels.to_le_bytes());
    h.extend_from_slice(&rate.to_le_bytes());
    h.extend_from_slice(&(rate * block).to_le_bytes());
    h.extend_from_slice(&(block as u16).to_le_bytes());
    h.extend_from_slice(&bits.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data_bytes.to_le_bytes());
    h
}

impl WavEncoder {
    pub fn new(mut w: BufWriter<File>, channels: u16, bits: u16) -> io::Result<Self> {
        let bits = if bits == 16 { 16 } else { 24 };
        w.write_all(&header(channels, bits, 0))?;
        Ok(Self {
            w,
            channels,
            bits,
            data_bytes: 0,
            scratch: Vec::new(),
        })
    }

    fn sizes(&self) -> u32 {
        // WAV sizes are 32-bit; recordings beyond 4 GB keep the maximum.
        self.data_bytes.min(u64::from(u32::MAX) - 36) as u32
    }
}

impl Encoder for WavEncoder {
    fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        self.scratch.clear();
        for s in samples {
            let v = s.clamp(-1.0, 1.0);
            if self.bits == 16 {
                self.scratch
                    .extend_from_slice(&((v * 32767.0).round() as i16).to_le_bytes());
            } else {
                let i = (v * 8_388_607.0).round() as i32;
                self.scratch.extend_from_slice(&i.to_le_bytes()[..3]);
            }
        }
        self.w.write_all(&self.scratch)?;
        self.data_bytes += self.scratch.len() as u64;
        Ok(())
    }

    fn checkpoint(&mut self) -> io::Result<()> {
        let size = self.sizes();
        self.w.flush()?;
        patch(&mut self.w, 4, &(36 + size).to_le_bytes())?;
        patch(&mut self.w, 40, &size.to_le_bytes())?;
        self.w.flush()?;
        let _ = self.channels;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        self.checkpoint()?;
        self.w.get_ref().sync_all()
    }
}
