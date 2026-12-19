use std::collections::VecDeque;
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

    /// Updates idle buffering for the selected device, with zero disabling it.
    fn configure_pre_recording(
        &mut self,
        _device_name: Option<&str>,
        _seconds: u32,
    ) -> JuResult<()> {
        Ok(())
    }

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

struct CaptureBuffer {
    samples: VecDeque<f32>,
    idle_limit: Option<usize>,
    stream_error: Option<String>,
}

impl CaptureBuffer {
    fn append(&mut self, samples: impl ExactSizeIterator<Item = f32>) {
        if let Some(limit) = self.idle_limit {
            if self.stream_error.is_some() {
                return;
            }
            let overflow = (self.samples.len() + samples.len()).saturating_sub(limit);
            let discard = overflow.min(self.samples.len());
            self.samples.drain(..discard);
            self.samples.extend(samples.skip(overflow - discard));
        } else {
            self.samples.extend(samples);
        }
    }
}

struct CaptureSession {
    stop_tx: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
    pre_recording: Option<(Option<String>, u32)>,
    buffer: Arc<Mutex<CaptureBuffer>>,
    sample_rate_hz: u32,
    channels: usize,
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Live audio capture adapter backed by `cpal` and `rubato`.
#[derive(Default)]
pub struct CpalAudioCapture {
    session: Option<CaptureSession>,
    recording: bool,
    pre_recording: Option<(Option<String>, u32)>,
}

impl CpalAudioCapture {
    /// Creates a new idle [`CpalAudioCapture`].
    pub fn new() -> Self {
        Self::default()
    }

    fn prepare_idle(&mut self) -> JuResult<()> {
        if let Some((device, seconds)) = &self.pre_recording {
            self.session = Some(open_capture(device.clone(), Some(*seconds))?);
        }
        Ok(())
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
    buffer: Arc<Mutex<CaptureBuffer>>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let errors = Arc::clone(&buffer);
    let err_fn = move |err: cpal::StreamError| {
        if let Ok(mut data) = errors.lock() {
            data.stream_error.get_or_insert_with(|| err.to_string());
            if data.idle_limit.is_some() {
                data.samples.clear();
            }
        }
    };

    match sample_format {
        SampleFormat::I16 => device.build_input_stream(
            stream_config,
            move |data: &[i16], _| {
                if let Ok(mut guard) = buffer.lock() {
                    guard.append(data.iter().map(|&s| f32::from(s) / 32768.0_f32));
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            stream_config,
            move |data: &[u16], _| {
                if let Ok(mut guard) = buffer.lock() {
                    guard.append(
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
                    guard.append(data.iter().copied());
                }
            },
            err_fn,
            None,
        ),
    }
}

fn open_capture(
    device_name: Option<String>,
    idle_seconds: Option<u32>,
) -> JuResult<CaptureSession> {
    let pre_recording = idle_seconds.map(|seconds| (device_name.clone(), seconds));
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = mpsc::channel();

    // Keep cpal::Stream on its worker so the adapter stays Send + Sync.
    let worker = std::thread::spawn(move || {
        let setup = || {
            let host = cpal::default_host();
            let (device, _) = find_input_device(&host, device_name.as_deref())?;
            let supported_config = device.default_input_config().map_err(|err| {
                JuError::AudioError(format!("failed to query default input config: {err}"))
            })?;
            let sample_format = supported_config.sample_format();
            let stream_config: StreamConfig = supported_config.into();
            let sample_rate_hz = stream_config.sample_rate.0;
            let channels = usize::from(stream_config.channels);
            let idle_limit =
                idle_seconds.map(|seconds| seconds as usize * sample_rate_hz as usize * channels);
            let buffer = Arc::new(Mutex::new(CaptureBuffer {
                samples: VecDeque::with_capacity(idle_limit.unwrap_or_default()),
                idle_limit,
                stream_error: None,
            }));

            let stream = build_cpal_input_stream(
                &device,
                &stream_config,
                sample_format,
                Arc::clone(&buffer),
            )
            .map_err(|err| JuError::AudioError(format!("failed to build input stream: {err}")))?;
            stream.play().map_err(|err| {
                JuError::AudioError(format!("failed to start audio input stream: {err}"))
            })?;
            Ok((stream, buffer, sample_rate_hz, channels))
        };

        match setup() {
            Ok((_stream, buffer, rate, channels)) => {
                if ready_tx.send(Ok((buffer, rate, channels))).is_ok() {
                    let _ = stop_rx.recv();
                }
            }
            Err(err) => {
                let _ = ready_tx.send(Err(err));
            }
        }
    });

    match ready_rx.recv() {
        Ok(Ok((buffer, sample_rate_hz, channels))) => Ok(CaptureSession {
            stop_tx,
            worker: Some(worker),
            pre_recording,
            buffer,
            sample_rate_hz,
            channels,
        }),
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

    fn configure_pre_recording(&mut self, device_name: Option<&str>, seconds: u32) -> JuResult<()> {
        let requested = (seconds > 0).then(|| (device_name.map(str::to_owned), seconds));
        if requested != self.pre_recording {
            self.pre_recording = requested;
            if !self.recording {
                self.session = None;
            }
        }
        if !self.recording && self.session.is_none() {
            self.prepare_idle()?;
        }
        Ok(())
    }

    fn start_recording(&mut self, device_name: Option<&str>) -> JuResult<()> {
        if self.recording {
            return Err(JuError::AudioError(
                "recording is already in progress".to_string(),
            ));
        }

        if let Some(session) = &self.session {
            let mut buffer = session.buffer.lock().unwrap_or_else(|err| err.into_inner());
            if buffer.stream_error.is_none() {
                buffer.idle_limit = None;
                self.recording = true;
                return Ok(());
            }
        }

        self.session = None;
        let mut session = open_capture(device_name.map(str::to_owned), None)?;
        session.pre_recording = self.pre_recording.clone();
        self.session = Some(session);
        self.recording = true;
        Ok(())
    }

    fn stop_recording(&mut self) -> JuResult<RecordedAudio> {
        if !self.recording {
            return Err(JuError::AudioError(
                "no active recording session".to_string(),
            ));
        }
        self.recording = false;
        let session = self
            .session
            .take()
            .expect("recording has a capture session");
        let same_settings = session.pre_recording == self.pre_recording;
        let (samples, stream_error) = {
            let mut buffer = session.buffer.lock().unwrap_or_else(|err| err.into_inner());
            let samples = std::mem::take(&mut buffer.samples);
            let limit =
                self.pre_recording
                    .as_ref()
                    .filter(|_| same_settings)
                    .map(|(_, seconds)| {
                        *seconds as usize * session.sample_rate_hz as usize * session.channels
                    });
            buffer.idle_limit = Some(limit.unwrap_or_default());
            buffer.samples = VecDeque::with_capacity(limit.unwrap_or_default());
            (samples, buffer.stream_error.clone())
        };
        let sample_rate_hz = session.sample_rate_hz;
        let channels = session.channels;
        if same_settings && self.pre_recording.is_some() && stream_error.is_none() {
            self.session = Some(session);
        } else {
            drop(session);
            let _ = self.prepare_idle();
        }

        if let Some(err) = stream_error {
            if samples.is_empty() {
                return Err(JuError::AudioError(format!("audio stream error: {err}")));
            }
        }

        let samples: Vec<f32> = samples.into();
        let mono = downmix_to_mono(&samples, channels);
        let resampled = resample_to_16khz(&mono, sample_rate_hz)?;

        Ok(RecordedAudio {
            samples: resampled,
            sample_rate_hz: TARGET_SAMPLE_RATE_HZ,
        })
    }

    fn is_recording(&self) -> bool {
        self.recording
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
    fn pre_recording_keeps_only_the_newest_samples_and_preserves_capture_order() {
        let mut buffer = CaptureBuffer {
            samples: VecDeque::new(),
            idle_limit: Some(4),
            stream_error: None,
        };
        buffer.append([1.0, 2.0, 3.0].into_iter());
        buffer.append([4.0, 5.0, 6.0].into_iter());
        assert_eq!(buffer.samples, [3.0, 4.0, 5.0, 6.0]);

        buffer.append([7.0, 8.0, 9.0, 10.0, 11.0, 12.0].into_iter());
        assert_eq!(buffer.samples, [9.0, 10.0, 11.0, 12.0]);

        buffer.idle_limit = None;
        buffer.append([13.0, 14.0].into_iter());
        assert_eq!(buffer.samples, [9.0, 10.0, 11.0, 12.0, 13.0, 14.0]);
    }

    #[test]
    fn list_input_devices_runs_on_worker_thread_without_panicking() {
        let capture = CpalAudioCapture::new();
        let _ = capture.list_input_devices();
    }
}
