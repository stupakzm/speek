use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use speek_core::audio::{downmix, to_i16, Resampler, TARGET_RATE};
use std::sync::mpsc::Sender;

/// 100 ms of 16 kHz audio per chunk.
pub const CHUNK: usize = (TARGET_RATE / 10) as usize;

/// Keeps the input stream alive; dropping it stops capture.
pub struct Capture {
    _stream: cpal::Stream,
    pub device_name: String,
}

pub fn start(tx: Sender<Vec<i16>>, err_tx: Sender<String>) -> Result<Capture, String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("no default input device")?;
    let device_name = device
        .description()
        .map(|d| d.to_string())
        .unwrap_or_else(|_| "unknown device".into());
    let supported = device.default_input_config().map_err(|e| format!("{device_name}: {e}"))?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = config.channels as usize;
    let rate = config.sample_rate;

    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, channels, rate, tx, err_tx),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, channels, rate, tx, err_tx),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, channels, rate, tx, err_tx),
        cpal::SampleFormat::U16 => build::<u16>(&device, config, channels, rate, tx, err_tx),
        other => return Err(format!("{device_name}: unsupported sample format {other:?}")),
    }
    .map_err(|e| format!("{device_name}: {e}"))?;
    stream.play().map_err(|e| format!("{device_name}: {e}"))?;
    Ok(Capture { _stream: stream, device_name })
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    rate: u32,
    tx: Sender<Vec<i16>>,
    err_tx: Sender<String>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let mut resampler = Resampler::new(rate);
    let mut pending: Vec<i16> = Vec::with_capacity(CHUNK * 2);
    let (mut f, mut mono, mut res) = (Vec::new(), Vec::new(), Vec::new());
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            f.clear();
            mono.clear();
            res.clear();
            f.extend(data.iter().map(|s| s.to_sample::<f32>()));
            downmix(&f, channels, &mut mono);
            resampler.process(&mono, &mut res);
            pending.extend(res.iter().map(|x| to_i16(*x)));
            while pending.len() >= CHUNK {
                let chunk: Vec<i16> = pending.drain(..CHUNK).collect();
                if tx.send(chunk).is_err() {
                    return;
                }
            }
        },
        move |e| {
            let _ = err_tx.send(e.to_string());
        },
        None,
    )
}
