use rubato::{FftFixedIn, Resampler};

// Keep the padded edge of a cumulative FFT snapshot out of the speech stream
// until another snapshot (or release) supplies the real samples.
pub(crate) const RESAMPLE_TAIL_SAMPLES: usize = 3200; // 200 ms at 16 kHz

#[cfg(not(target_os = "macos"))]
mod cpal;
#[cfg(not(target_os = "macos"))]
use self::cpal::Recording;
mod worker;
pub use worker::{check_microphone, run_worker, start_worker, stop_on_release};

pub fn microphone_permission() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "AVFoundation", kind = "framework")]
        extern "C" {
            static AVMediaTypeAudio: *const objc2::runtime::AnyObject;
        }
        // AVCaptureDevice's class method is thread-safe and returns NSInteger.
        // Read consent only; the Settings Enable action owns permission prompts.
        let status: isize = unsafe {
            objc2::msg_send![objc2::class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio]
        };
        match status {
            0 => "not_requested",
            1 => "restricted",
            2 => "denied",
            3 => "authorized",
            _ => "unknown",
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        "authorized" // Other platforms report device/permission errors through CPAL.
    }
}

pub enum Command {
    Start(u64),
    StartAmbient(u64),
    Stop(u64),
    Preview(u64),
    Confirm(u64, f64),
}
pub enum Event {
    Prepared,
    Stage(String),
    Started(Result<(), String>),
    Stopped(Result<Vec<f32>, String>),
    Preview(Result<Vec<f32>, String>),
    Utterance(Result<Vec<f32>, String>, f64),
    Candidate(Vec<f32>, f64),
    SpeechStarted,
    AmbientIdle,
    Meter(f32),
    Failed(String),
}
pub struct Reply {
    pub generation: u64,
    pub event: Event,
}

pub fn resample(input: &[f32], rate: u32) -> Result<Vec<f32>, String> {
    if rate == 16000 || input.is_empty() {
        return Ok(input.to_vec());
    }
    let mut resampler =
        FftFixedIn::<f32>::new(rate as usize, 16000, 1024, 1, 1).map_err(|e| e.to_string())?;
    let delay = resampler.output_delay();
    let length = (input.len() as u64 * 16000 / rate as u64) as usize;
    let mut output = Vec::new();
    for chunk in input.chunks(1024) {
        let mut block = vec![0.0; 1024];
        block[..chunk.len()].copy_from_slice(chunk);
        output.extend(
            resampler
                .process(&[block], None)
                .map_err(|e| e.to_string())?
                .remove(0),
        );
    }
    while output.len() < delay + length {
        output.extend(
            resampler
                .process(&[vec![0.0; 1024]], None)
                .map_err(|e| e.to_string())?
                .remove(0),
        );
    }
    Ok(output[delay..delay + length].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resampling_preserves_duration_and_signal() {
        for rate in [16000, 44100, 48000] {
            let input: Vec<f32> = (0..rate)
                .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5)
                .collect();
            let output = resample(&input, rate).unwrap();
            assert_eq!(output.len(), 16000);
            let rms = (output.iter().map(|x| x * x).sum::<f32>() / 16000.0).sqrt();
            assert!((0.34..0.37).contains(&rms));
        }
        assert!(resample(&[], 48000).unwrap().is_empty());
    }
    #[test]
    fn cumulative_resampled_audio_is_stable_before_the_retained_tail() {
        for rate in [8000, 44100, 48000, 192000] {
            let input: Vec<f32> = (0..rate * 3)
                .map(|i| (i as f32 * 0.017).sin() * 0.4)
                .collect();
            let complete = resample(&input, rate).unwrap();
            for millis in [1137, 1721, 2463] {
                let snapshot = resample(&input[..rate as usize * millis / 1000], rate).unwrap();
                let stable = snapshot.len().saturating_sub(RESAMPLE_TAIL_SAMPLES);
                let difference = snapshot[..stable]
                    .iter()
                    .zip(&complete[..stable])
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0_f32, f32::max);
                assert!(
                    difference < 1e-6,
                    "{rate} Hz at {millis} ms changed earlier samples by {difference}"
                );
            }
        }
    }
}
