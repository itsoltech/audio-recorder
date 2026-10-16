use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ar_engine::{SinkShared, SourceShared};
use ar_graph::{ChannelSel, DeviceRef};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::watch::op;
use crate::{CaptureError, CaptureStream, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub channels: u16,
    pub is_default: bool,
}

fn describe(dev: &cpal::Device, input: bool, default_id: Option<&str>) -> Option<DeviceInfo> {
    let id = dev.id().ok()?.to_string();
    let name = dev
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| id.clone());
    let config = if input {
        dev.default_input_config().ok()?
    } else {
        dev.default_output_config().ok()?
    };
    Some(DeviceInfo {
        is_default: default_id == Some(id.as_str()),
        id,
        name,
        channels: config.channels(),
    })
}

pub fn list_inputs() -> Vec<DeviceInfo> {
    let _op = op("listing input devices");
    let host = cpal::default_host();
    let default = host
        .default_input_device()
        .and_then(|d| d.id().ok())
        .map(|i| i.to_string());
    host.input_devices()
        .map(|it| {
            it.filter_map(|d| describe(&d, true, default.as_deref()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn list_outputs() -> Vec<DeviceInfo> {
    let _op = op("listing output devices");
    let host = cpal::default_host();
    let default = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|i| i.to_string());
    host.output_devices()
        .map(|it| {
            it.filter_map(|d| describe(&d, false, default.as_deref()))
                .collect()
        })
        .unwrap_or_default()
}

fn resolve(dev: &DeviceRef, input: bool) -> Result<(cpal::Device, String)> {
    let host = cpal::default_host();
    let device = match dev {
        DeviceRef::Default => {
            if input {
                host.default_input_device()
            } else {
                host.default_output_device()
            }
        }
        DeviceRef::Named { id, .. } => id.parse().ok().and_then(|id| host.device_by_id(&id)),
    }
    .ok_or(CaptureError::DeviceMissing)?;
    let id = device.id().map(|i| i.to_string()).unwrap_or_default();
    Ok((device, id))
}

/// A cpal stream plus the id of the device it was opened on, so the
/// supervisor can follow changes of the default device.
pub struct DeviceStream {
    stream: Option<cpal::Stream>,
    alive: Arc<AtomicBool>,
    device_id: String,
    follows_default: bool,
    input: bool,
}

impl CaptureStream for DeviceStream {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    fn needs_restart(&self) -> bool {
        if !self.follows_default {
            return false;
        }
        let _op = op("reading the default device");
        let host = cpal::default_host();
        let current = if self.input {
            host.default_input_device()
        } else {
            host.default_output_device()
        };
        current
            .and_then(|d| d.id().ok())
            .is_some_and(|id| id.to_string() != self.device_id)
    }
}

impl Drop for DeviceStream {
    fn drop(&mut self) {
        let _op = op("closing a device stream");
        drop(self.stream.take());
    }
}

fn map_build_error(e: cpal::Error) -> CaptureError {
    let text = e.to_string();
    if text.to_lowercase().contains("denied") || text.contains("0x80070005") {
        CaptureError::MicrophoneDenied
    } else {
        CaptureError::Other(text)
    }
}

pub fn open_input(
    dev: &DeviceRef,
    channels: ChannelSel,
    shared: &Arc<SourceShared>,
) -> Result<DeviceStream> {
    let _op = op("opening an input device");
    let (device, device_id) = resolve(dev, true)?;
    let supported = device
        .default_input_config()
        .map_err(|e| CaptureError::Other(e.to_string()))?;
    let rate = supported.sample_rate();
    let ch = supported.channels() as usize;
    let config = cpal::StreamConfig {
        channels: supported.channels(),
        sample_rate: rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let mut writer = shared.writer(rate, channels);
    let alive = Arc::new(AtomicBool::new(true));
    let alive_err = alive.clone();
    let err = move |e: cpal::Error| {
        tracing::warn!("input stream error: {e}");
        alive_err.store(false, Ordering::Relaxed);
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _: &_| writer.write(data, ch),
            err,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut conv = vec![0.0f32; 4096 * ch];
            device.build_input_stream(
                config,
                move |data: &[i16], _: &_| {
                    for part in data.chunks(conv.len()) {
                        for (o, s) in conv.iter_mut().zip(part) {
                            *o = *s as f32 / 32768.0;
                        }
                        writer.write(&conv[..part.len()], ch);
                    }
                },
                err,
                None,
            )
        }
        cpal::SampleFormat::I32 => {
            let mut conv = vec![0.0f32; 4096 * ch];
            device.build_input_stream(
                config,
                move |data: &[i32], _: &_| {
                    for part in data.chunks(conv.len()) {
                        for (o, s) in conv.iter_mut().zip(part) {
                            *o = *s as f32 / 2_147_483_648.0;
                        }
                        writer.write(&conv[..part.len()], ch);
                    }
                },
                err,
                None,
            )
        }
        other => {
            return Err(CaptureError::Other(format!(
                "Unsupported sample format {other:?}"
            )));
        }
    }
    .map_err(map_build_error)?;
    stream
        .play()
        .map_err(|e| CaptureError::Other(e.to_string()))?;
    Ok(DeviceStream {
        stream: Some(stream),
        alive,
        device_id,
        follows_default: matches!(dev, DeviceRef::Default),
        input: true,
    })
}

pub fn open_output(dev: &DeviceRef, shared: &Arc<SinkShared>) -> Result<DeviceStream> {
    let _op = op("opening an output device");
    let (device, device_id) = resolve(dev, false)?;
    let supported = device
        .default_output_config()
        .map_err(|e| CaptureError::Other(e.to_string()))?;
    let rate = supported.sample_rate();
    let ch = supported.channels() as usize;
    let config = cpal::StreamConfig {
        channels: supported.channels(),
        sample_rate: rate,
        buffer_size: cpal::BufferSize::Default,
    };
    let mut reader = shared.reader(rate);
    let alive = Arc::new(AtomicBool::new(true));
    let alive_err = alive.clone();
    let err = move |e: cpal::Error| {
        tracing::warn!("output stream error: {e}");
        alive_err.store(false, Ordering::Relaxed);
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            config,
            move |data: &mut [f32], _: &_| reader.read(data, ch),
            err,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut conv = vec![0.0f32; 4096 * ch];
            device.build_output_stream(
                config,
                move |data: &mut [i16], _: &_| {
                    for part in data.chunks_mut(conv.len()) {
                        let n = part.len();
                        reader.read(&mut conv[..n], ch);
                        for (o, s) in part.iter_mut().zip(&conv[..n]) {
                            *o = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    }
                },
                err,
                None,
            )
        }
        other => {
            return Err(CaptureError::Other(format!(
                "Unsupported sample format {other:?}"
            )));
        }
    }
    .map_err(|e| CaptureError::Other(e.to_string()))?;
    stream
        .play()
        .map_err(|e| CaptureError::Other(e.to_string()))?;
    Ok(DeviceStream {
        stream: Some(stream),
        alive,
        device_id,
        follows_default: matches!(dev, DeviceRef::Default),
        input: false,
    })
}
