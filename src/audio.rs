use anyhow::{bail, Context, Result};
use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, SampleFormat, Stream,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender},
    Arc,
};

pub const RATE: usize = 16_000;
pub const FRAME: usize = 512;

pub fn microphones() -> Vec<String> {
    cpal::default_host()
        .input_devices()
        .map(|ds| ds.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default()
}

// A continuous fractional-phase sampler. Keep the low-pass filter and phase
// between callbacks so 44.1 kHz devices never drop a fraction of a sample.
pub struct Sampler {
    rate: u64,
    phase: u64,
    prev: f32,
    filter: [f32; 4],
    alpha: f32,
}
impl Sampler {
    pub fn new(rate: u32) -> Self {
        let alpha = if rate <= RATE as u32 {
            1.0
        } else {
            1.0 - (-std::f32::consts::TAU * 7700.0 / rate as f32).exp()
        };
        Self {
            rate: rate as u64,
            phase: 0,
            prev: 0.0,
            filter: [0.0; 4],
            alpha,
        }
    }
    pub fn push(&mut self, mut x: f32, out: &mut Vec<f32>) {
        for f in &mut self.filter {
            *f += self.alpha * (x - *f);
            x = *f;
        }
        self.phase += RATE as u64;
        while self.phase >= self.rate {
            self.phase -= self.rate;
            out.push(x + (self.prev - x) * self.phase as f32 / RATE as f32);
        }
        self.prev = x;
    }
}

pub struct Capture {
    pub stream: Stream,
    pub rx: Receiver<Vec<f32>>,
    pub failed: Arc<AtomicBool>,
    pub description: String,
}

fn make_stream<T: cpal::SizedSample + Copy + 'static>(
    device: &Device,
    cfg: &cpal::StreamConfig,
    tx: SyncSender<Vec<f32>>,
    failed: Arc<AtomicBool>,
    convert: fn(T) -> f32,
) -> Result<Stream> {
    let channels = cfg.channels as usize;
    let mut sampler = Sampler::new(cfg.sample_rate.0);
    let err = failed.clone();
    Ok(device.build_input_stream(
        cfg,
        move |data: &[T], _| {
            let mut buf = Vec::with_capacity(data.len() / channels + 1);
            for frame in data.chunks_exact(channels) {
                let mono = frame.iter().copied().map(convert).sum::<f32>() / channels as f32;
                sampler.push(mono, &mut buf);
            }
            if tx.try_send(buf).is_err() {
                failed.store(true, Ordering::Release);
            }
        },
        move |_| err.store(true, Ordering::Release),
        None,
    )?)
}

pub fn open(name: &str) -> Result<Capture> {
    let host = cpal::default_host();
    let device = if name.is_empty() {
        host.default_input_device()
    } else {
        host.input_devices()?
            .find(|d| d.name().ok().as_deref() == Some(name))
    }
    .context(
        "No microphone found. Check Windows microphone privacy settings and select an input.",
    )?;
    let format = device.default_input_config()?;
    let cfg = format.config();
    let (tx, rx) = mpsc::sync_channel(256);
    let failed = Arc::new(AtomicBool::new(false));
    let stream = match format.sample_format() {
        SampleFormat::F32 => make_stream(&device, &cfg, tx, failed.clone(), |x: f32| x)?,
        SampleFormat::I16 => make_stream(&device, &cfg, tx, failed.clone(), |x: i16| {
            x as f32 / 32768.0
        })?,
        SampleFormat::U16 => make_stream(&device, &cfg, tx, failed.clone(), |x: u16| {
            x as f32 / 32768.0 - 1.0
        })?,
        SampleFormat::I32 => make_stream(&device, &cfg, tx, failed.clone(), |x: i32| {
            x as f32 / 2147483648.0
        })?,
        other => bail!("Unsupported microphone sample format {other:?}"),
    };
    let description = format!(
        "{}  •  {} Hz  •  {} ch",
        device.name()?,
        cfg.sample_rate.0,
        cfg.channels
    );
    stream.play()?;
    Ok(Capture {
        stream,
        rx,
        failed,
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn common_device_rates_keep_exact_duration() {
        for hz in [8000, 16000, 44100, 48000, 96000] {
            let mut s = Sampler::new(hz);
            let mut v = Vec::new();
            for _ in 0..hz {
                s.push(0.25, &mut v);
            }
            assert_eq!(v.len(), RATE);
            assert!((v[RATE - 1] - 0.25).abs() < 1e-4);
        }
    }
}
