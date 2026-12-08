use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use ju_core::features::audio::service::TARGET_SAMPLE_RATE_HZ;
use ju_core::shared::error::{JuError, JuResult};
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

const RESAMPLE_CHUNK_SIZE: usize = 1024;

/// Metadata describing an available audio input device.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
}

/// Captured audio normalized to 16kHz mono `f32` PCM.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedAudio {
    pub samples: Vec<f32>,
    pub sample_rate_hz: u32,
}

/// Abstraction over audio input enumeration and recording for testability.
pub trait AudioCapture: Send + Sync {
    /// Lists available audio input devices.
    fn list_input_devices(&self) -> JuResult<Vec<AudioDeviceInfo>>;

    /// Starts capturing audio from `device_name` (or the default input device when `None`).
    fn start_recording(&mut self, device_name: Option<&str>) -> JuResult<()>;

    /// Stops capturing audio and returns normalized 16kHz mono `f32` PCM samples.
    fn stop_recording(&mut self) -> JuResult<RecordedAudio>;

    /// Returns `true` when recording is currently active.
    fn is_recording(&self) -> bool;
}

/// Downmixes interleaved multi-channel `f32` PCM samples into mono.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if interleaved.is_empty() || channels == 0 {
        return Vec::new();
    }
    if channels == 1 {
        return interleaved.to_vec();
    }

    let inv_channels = 1.0_f32 / (channels as f32);
    interleaved
        .chunks_exact(channels)
        .map(|frame| frame.iter().copied().sum::<f32>() * inv_channels)
        .collect()
}

/// Resamples mono `f32` PCM samples from `source_sample_rate_hz` to [`TARGET_SAMPLE_RATE_HZ`] (16kHz).
pub fn resample_to_16khz(mono: &[f32], source_sample_rate_hz: u32) -> JuResult<Vec<f32>> {
    if source_sample_rate_hz == 0 {
        return Err(JuError::AudioError(
            "source sample rate must be greater than zero".to_string(),
        ));
    }

    if mono.is_empty() || source_sample_rate_hz == TARGET_SAMPLE_RATE_HZ {
        return Ok(mono.to_vec());
    }

    let ratio = f64::from(TARGET_SAMPLE_RATE_HZ) / f64::from(source_sample_rate_hz);
    let params = SincInterpolationParameters {
        sinc_len: 256,
        f_cutoff: 0.95,
        interpolation: SincInterpolationType::Linear,
        oversampling_factor: 256,
        window: WindowFunction::BlackmanHarris2,
    };

    let mut resampler = SincFixedIn::<f32>::new(ratio, 2.0, params, RESAMPLE_CHUNK_SIZE, 1)
        .map_err(|err| JuError::AudioError(format!("failed to initialize resampler: {err}")))?;

    let mut output = Vec::with_capacity(((mono.len() as f64) * ratio) as usize + 64);
    let mut offset = 0;

    while offset + RESAMPLE_CHUNK_SIZE <= mono.len() {
        let chunk = &mono[offset..offset + RESAMPLE_CHUNK_SIZE];
        let mut resampled = resampler
            .process(&[chunk], None)
            .map_err(|err| JuError::AudioError(format!("resampling chunk failed: {err}")))?;
        if let Some(ch0) = resampled.pop() {
            output.extend_from_slice(&ch0);
        }
        offset += RESAMPLE_CHUNK_SIZE;
    }

    if offset < mono.len() {
        let remainder = &mono[offset..];
        let mut resampled = resampler
            .process_partial(Some(&[remainder]), None)
            .map_err(|err| JuError::AudioError(format!("resampling tail failed: {err}")))?;
        if let Some(ch0) = resampled.pop() {
            output.extend_from_slice(&ch0);
        }
    }

    Ok(output)
}

struct CapturedRawBuffer {
    samples: Vec<f32>,
    sample_rate_hz: u32,
    channels: usize,
    stream_error: Option<String>,
}

struct ActiveCaptureSession {
    stop_tx: mpsc::Sender<()>,
    worker: JoinHandle<CapturedRawBuffer>,
}

/// Live audio capture adapter backed by `cpal` and `rubato`.
pub struct CpalAudioCapture {
    active: Option<ActiveCaptureSession>,
}

impl CpalAudioCapture {
    /// Creates a new idle [`CpalAudioCapture`].
    pub fn new() -> Self {
        Self { active: None }
    }
}

impl Default for CpalAudioCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for CpalAudioCapture {
    fn drop(&mut self) {
        if let Some(session) = self.active.take() {
            let _ = session.stop_tx.send(());
            let _ = session.worker.join();
        }
    }
}

fn find_input_device(
    host: &cpal::Host,
    device_name: Option<&str>,
) -> JuResult<(cpal::Device, String)> {
    match device_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(requested) => {
            let mut devices = host.input_devices().map_err(|err| {
                JuError::AudioError(format!("failed to enumerate input devices: {err}"))
            })?;
            let found = devices.find(|dev| dev.name().ok().as_deref() == Some(requested));
            let device = found.ok_or_else(|| {
                JuError::AudioError(format!("input audio device '{requested}' not found"))
            })?;
            Ok((device, requested.to_string()))
        }
        None => {
            let device = host.default_input_device().ok_or_else(|| {
                JuError::AudioError("no default audio input device available".to_string())
            })?;
            let name = device
                .name()
                .unwrap_or_else(|_| "Default Input".to_string());
            Ok((device, name))
        }
    }
}

fn build_cpal_input_stream(
    device: &cpal::Device,
    stream_config: &StreamConfig,
    sample_format: SampleFormat,
    buffer: Arc<Mutex<Vec<f32>>>,
    error_slot: Arc<Mutex<Option<String>>>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let err_fn = move |err: cpal::StreamError| {
        if let Ok(mut guard) = error_slot.lock() {
            guard.get_or_insert_with(|| err.to_string());
        }
    };

    match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            stream_config,
            move |data: &[f32], _| {
                if let Ok(mut guard) = buffer.lock() {
                    guard.extend_from_slice(data);
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            stream_config,
            move |data: &[i16], _| {
                if let Ok(mut guard) = buffer.lock() {
                    guard.extend(data.iter().map(|&s| f32::from(s) / 32768.0_f32));
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            stream_config,
            move |data: &[u16], _| {
                if let Ok(mut guard) = buffer.lock() {
                    guard.extend(
                        data.iter()
                            .map(|&s| (f32::from(s) - 32768.0_f32) / 32768.0_f32),
                    );
                }
            },
            err_fn,
            None,
        ),
        _ => device.build_input_stream(
            stream_config,
            move |data: &[f32], _| {
                if let Ok(mut guard) = buffer.lock() {
                    guard.extend_from_slice(data);
                }
            },
            err_fn,
            None,
        ),
    }
}

fn enumerate_input_devices_on_current_thread() -> JuResult<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|device| device.name().ok());
    let devices = host
        .input_devices()
        .map_err(|err| JuError::AudioError(format!("failed to list audio input devices: {err}")))?;

    let mut list = Vec::new();
    for device in devices {
        if let Ok(name) = device.name() {
            let is_default = default_name.as_deref() == Some(name.as_str());
            list.push(AudioDeviceInfo { name, is_default });
        }
    }
    Ok(list)
}

impl AudioCapture for CpalAudioCapture {
    fn list_input_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        // Run WASAPI/CoreAudio enumeration on a fresh thread so Windows UI/STA COM
        // initialization cannot cause RPC_E_CHANGED_MODE errors.
        let worker = std::thread::Builder::new()
            .name("ju-audio-devices".to_string())
            .spawn(enumerate_input_devices_on_current_thread)
            .map_err(|err| {
                JuError::AudioError(format!("failed to spawn audio device enumeration: {err}"))
            })?;
        worker.join().map_err(|_| {
            JuError::AudioError("audio device enumeration thread panicked".to_string())
        })?
    }

    fn start_recording(&mut self, device_name: Option<&str>) -> JuResult<()> {
        if self.active.is_some() {
            return Err(JuError::AudioError(
                "recording is already in progress".to_string(),
            ));
        }

        let requested_device = device_name.map(str::to_string);
        let (ready_tx, ready_rx) = mpsc::channel::<JuResult<()>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();

        // Keep cpal::Stream strictly inside the capture thread so CpalAudioCapture stays Send + Sync.
        let worker = std::thread::spawn(move || {
            let host = cpal::default_host();
            let (device, _resolved_name) =
                match find_input_device(&host, requested_device.as_deref()) {
                    Ok(found) => found,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.clone()));
                        return CapturedRawBuffer {
                            samples: Vec::new(),
                            sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
                            channels: 1,
                            stream_error: Some(err.to_string()),
                        };
                    }
                };

            let supported_config = match device.default_input_config() {
                Ok(cfg) => cfg,
                Err(err) => {
                    let msg = format!("failed to query default input config: {err}");
                    let _ = ready_tx.send(Err(JuError::AudioError(msg.clone())));
                    return CapturedRawBuffer {
                        samples: Vec::new(),
                        sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
                        channels: 1,
                        stream_error: Some(msg),
                    };
                }
            };

            let sample_format = supported_config.sample_format();
            let stream_config: StreamConfig = supported_config.into();
            let sample_rate_hz = stream_config.sample_rate.0;
            let channels = usize::from(stream_config.channels);

            let samples_buf = Arc::new(Mutex::new(Vec::<f32>::new()));
            let error_slot = Arc::new(Mutex::new(None::<String>));

            let stream = match build_cpal_input_stream(
                &device,
                &stream_config,
                sample_format,
                Arc::clone(&samples_buf),
                Arc::clone(&error_slot),
            ) {
                Ok(stream) => stream,
                Err(err) => {
                    let msg = format!("failed to build input stream: {err}");
                    let _ = ready_tx.send(Err(JuError::AudioError(msg.clone())));
                    return CapturedRawBuffer {
                        samples: Vec::new(),
                        sample_rate_hz,
                        channels,
                        stream_error: Some(msg),
                    };
                }
            };

            if let Err(err) = stream.play() {
                let msg = format!("failed to start audio input stream: {err}");
                let _ = ready_tx.send(Err(JuError::AudioError(msg.clone())));
                return CapturedRawBuffer {
                    samples: Vec::new(),
                    sample_rate_hz,
                    channels,
                    stream_error: Some(msg),
                };
            }

            let _ = ready_tx.send(Ok(()));
            let _ = stop_rx.recv();
            drop(stream);

            let captured = match samples_buf.lock() {
                Ok(mut guard) => std::mem::take(&mut *guard),
                Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
            };
            let stream_error = match error_slot.lock() {
                Ok(mut guard) => guard.take(),
                Err(poisoned) => poisoned.into_inner().take(),
            };

            CapturedRawBuffer {
                samples: captured,
                sample_rate_hz,
                channels,
                stream_error,
            }
        });

        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.active = Some(ActiveCaptureSession { stop_tx, worker });
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(err) => {
                let _ = worker.join();
                Err(JuError::AudioError(format!(
                    "audio capture worker terminated unexpectedly: {err}"
                )))
            }
        }
    }

    fn stop_recording(&mut self) -> JuResult<RecordedAudio> {
        let session = self
            .active
            .take()
            .ok_or_else(|| JuError::AudioError("no active recording session".to_string()))?;

        let _ = session.stop_tx.send(());
        let captured = session
            .worker
            .join()
            .map_err(|_| JuError::AudioError("audio capture worker thread panicked".to_string()))?;

        if let Some(err) = captured.stream_error {
            if captured.samples.is_empty() {
                return Err(JuError::AudioError(format!("audio stream error: {err}")));
            }
        }

        let mono = downmix_to_mono(&captured.samples, captured.channels);
        let resampled = resample_to_16khz(&mono, captured.sample_rate_hz)?;

        Ok(RecordedAudio {
            samples: resampled,
            sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
        })
    }

    fn is_recording(&self) -> bool {
        self.active.is_some()
    }
}

/// Deterministic mock [`AudioCapture`] implementation for unit and integration tests.
#[derive(Debug, Clone)]
pub struct MockAudioCapture {
    devices: Vec<AudioDeviceInfo>,
    canned_samples: Vec<f32>,
    canned_sample_rate_hz: u32,
    recording: bool,
    last_selected_device: Option<String>,
    fail_on_start: Option<String>,
}

impl MockAudioCapture {
    /// Creates a [`MockAudioCapture`] returning `samples` (assumed mono at `sample_rate_hz`).
    pub fn new(devices: Vec<AudioDeviceInfo>, samples: Vec<f32>, sample_rate_hz: u32) -> Self {
        Self {
            devices,
            canned_samples: samples,
            canned_sample_rate_hz: sample_rate_hz,
            recording: false,
            last_selected_device: None,
            fail_on_start: None,
        }
    }

    /// Configures `start_recording` to fail with the provided error message.
    pub fn set_fail_on_start(&mut self, message: impl Into<String>) {
        self.fail_on_start = Some(message.into());
    }

    /// Returns the device name passed to the most recent `start_recording` call.
    pub fn last_selected_device(&self) -> Option<&str> {
        self.last_selected_device.as_deref()
    }
}

impl AudioCapture for MockAudioCapture {
    fn list_input_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        Ok(self.devices.clone())
    }

    fn start_recording(&mut self, device_name: Option<&str>) -> JuResult<()> {
        if self.recording {
            return Err(JuError::AudioError(
                "mock recording is already active".to_string(),
            ));
        }
        if let Some(err_msg) = &self.fail_on_start {
            return Err(JuError::AudioError(err_msg.clone()));
        }
        if let Some(name) = device_name {
            let exists = self.devices.iter().any(|dev| dev.name == name);
            if !exists {
                return Err(JuError::AudioError(format!(
                    "mock input device '{name}' not found"
                )));
            }
        }
        self.last_selected_device = device_name.map(str::to_string);
        self.recording = true;
        Ok(())
    }

    fn stop_recording(&mut self) -> JuResult<RecordedAudio> {
        if !self.recording {
            return Err(JuError::AudioError(
                "mock recording is not active".to_string(),
            ));
        }
        self.recording = false;
        let samples = resample_to_16khz(&self.canned_samples, self.canned_sample_rate_hz)?;
        Ok(RecordedAudio {
            samples,
            sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
        })
    }

    fn is_recording(&self) -> bool {
        self.recording
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_input_devices_runs_on_worker_thread_without_panicking() {
        let capture = CpalAudioCapture::new();
        let _ = capture.list_input_devices();
    }
}
