use super::resample;
use ::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{Arc, Mutex};

pub struct Recording {
    _stream: ::cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    pub(super) error: Arc<Mutex<Option<String>>>,
    rate: u32,
}

impl Recording {
    pub fn start(mut progress: impl FnMut(&str)) -> Result<Self, String> {
        progress("selecting input device");
        let device = ::cpal::default_host()
            .default_input_device()
            .ok_or("No microphone found")?;
        if let Ok(description) = device.description() {
            progress(&format!("input device: {}", description.name()));
        }
        progress("reading input format");
        let config = device.default_input_config().map_err(|e| e.to_string())?;
        if config.channels() == 0 || config.sample_rate() == 0 {
            return Err("The input device reported an invalid audio format".into());
        }
        progress(&format!(
            "opening input: {} Hz, {} channels",
            config.sample_rate(),
            config.channels()
        ));
        let samples = Arc::new(Mutex::new(Vec::with_capacity(
            config.sample_rate() as usize * 2,
        )));
        let error = Arc::new(Mutex::new(None));
        let stream = match config.sample_format() {
            ::cpal::SampleFormat::F32 => {
                build::<f32>(&device, config.into(), samples.clone(), error.clone())
            }
            ::cpal::SampleFormat::I16 => {
                build::<i16>(&device, config.into(), samples.clone(), error.clone())
            }
            ::cpal::SampleFormat::U16 => {
                build::<u16>(&device, config.into(), samples.clone(), error.clone())
            }
            other => Err(format!("Unsupported microphone format: {other}")),
        }?;
        progress("starting input stream");
        stream
            .play()
            .map_err(|e| format!("Could not start microphone: {e}"))?;
        Ok(Self {
            _stream: stream,
            samples,
            error,
            rate: config.sample_rate(),
        })
    }

    pub(super) fn snapshot_recent(&self, seconds: Option<usize>) -> Result<Vec<f32>, String> {
        if let Some(error) = self.error.lock().map_err(|e| e.to_string())?.clone() {
            return Err(error);
        }
        // Never hold the audio callback's mutex while running the FFT. The
        // speech worker consumes only new samples from cumulative snapshots.
        let samples = {
            let samples = self.samples.lock().map_err(|e| e.to_string())?;
            let start = seconds.map_or(0, |s| samples.len().saturating_sub(s * self.rate as usize));
            samples[start..].to_vec()
        };
        resample(&samples, self.rate)
    }

    pub fn meter(&self) -> f32 {
        let Ok(samples) = self.samples.lock() else {
            return 0.0;
        };
        let tail = &samples[samples.len().saturating_sub(1024)..];
        (tail.iter().map(|s| s * s).sum::<f32>() / tail.len().max(1) as f32).sqrt()
    }

    pub(super) fn has_frames(&self) -> bool {
        self.samples.lock().is_ok_and(|samples| !samples.is_empty())
    }
}

fn build<T>(
    device: &::cpal::Device,
    config: ::cpal::StreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<::cpal::Stream, String>
where
    T: ::cpal::SizedSample,
    f32: ::cpal::FromSample<T>,
{
    let channels = config.channels as usize;
    let limit = config.sample_rate as usize * 120;
    device
        .build_input_stream(
            config,
            move |input: &[T], _| {
                if let Ok(mut output) = samples.lock() {
                    let available = limit.saturating_sub(output.len());
                    output.extend(input.chunks_exact(channels).take(available).map(|frame| {
                        frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32
                    }));
                }
            },
            move |e| {
                // These report a glitch, a completed reroute, or reduced
                // scheduling priority; the stream itself is still usable.
                if matches!(
                    e.kind(),
                    ::cpal::ErrorKind::Xrun
                        | ::cpal::ErrorKind::DeviceChanged
                        | ::cpal::ErrorKind::RealtimeDenied
                ) {
                    return;
                }
                if let Ok(mut slot) = error.lock() {
                    *slot = Some(format!("Microphone disconnected: {e}"));
                }
            },
            Some(std::time::Duration::from_secs(2)),
        )
        .map_err(|e| e.to_string())
}
