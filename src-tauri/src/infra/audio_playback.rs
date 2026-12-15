use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use ju_core::features::training::service::decode_wav_pcm16_mono;
use ju_core::shared::error::{JuError, JuResult};

use crate::infra::audio_capture::AudioDeviceInfo;

const TRAILING_SILENCE_MS: usize = 80;
const MS_PER_SEC: usize = 1_000;
const PCM16_SCALE: f32 = 32_767.0;
const U16_MIDPOINT: f32 = 32_768.0;

/// Callback invoked when playback finishes naturally (`None`) or fails (`Some(error)`).
pub type PlaybackFinishCallback = Arc<dyn Fn(Option<String>) + Send + Sync + 'static>;

/// Abstraction over audio output device enumeration and WAV playback.
pub trait AudioPlayback: Send + Sync {
    /// Lists available audio output devices.
    fn list_output_devices(&self) -> JuResult<Vec<AudioDeviceInfo>>;

    /// Starts playing `wav_bytes` on `device_name` (or the default output device when `None`).
    fn start_playback(
        &mut self,
        wav_bytes: &[u8],
        device_name: Option<&str>,
        on_finish: Option<PlaybackFinishCallback>,
    ) -> JuResult<()>;

    /// Stops any active playback immediately.
    fn stop_playback(&mut self);

    /// Returns `true` when playback is currently active.
    fn is_playing(&self) -> bool;
}

/// Resamples mono `f32` PCM samples from `src_rate` to `dst_rate` using linear interpolation.
pub fn resample_linear(mono: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if mono.is_empty() || src_rate == 0 || dst_rate == 0 || src_rate == dst_rate {
        return mono.to_vec();
    }

    let ratio = f64::from(dst_rate) / f64::from(src_rate);
    let out_len = ((mono.len() as f64) * ratio).round().max(1.0) as usize;
    let inv_ratio = f64::from(src_rate) / f64::from(dst_rate);
    let last_idx = mono.len() - 1;

    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = (i as f64) * inv_ratio;
        let idx = (pos.floor() as usize).min(last_idx);
        let frac = (pos - (idx as f64)) as f32;
        let next_idx = (idx + 1).min(last_idx);
        let sample = mono[idx] + (mono[next_idx] - mono[idx]) * frac;
        out.push(sample);
    }
    out
}

enum WorkerEvent {
    Stop,
    Finished(Option<String>),
}

struct ActivePlaybackSession {
    event_tx: mpsc::Sender<WorkerEvent>,
    worker: JoinHandle<()>,
}

struct PlaybackFeed {
    samples: Vec<f32>,
    pos: usize,
    tail_remaining: usize,
    event_tx: Option<mpsc::Sender<WorkerEvent>>,
}

impl PlaybackFeed {
    fn new(samples: Vec<f32>, dst_rate: u32, event_tx: mpsc::Sender<WorkerEvent>) -> Self {
        let rate_usize = usize::try_from(dst_rate).unwrap_or(48_000);
        let tail_remaining = (rate_usize * TRAILING_SILENCE_MS) / MS_PER_SEC;
        Self {
            samples,
            pos: 0,
            tail_remaining,
            event_tx: Some(event_tx),
        }
    }

    fn next_mono(&mut self) -> f32 {
        if self.pos < self.samples.len() {
            let s = self.samples[self.pos];
            self.pos += 1;
            return s;
        }
        if self.tail_remaining > 0 {
            self.tail_remaining -= 1;
            return 0.0;
        }
        if let Some(tx) = self.event_tx.take() {
            let _ = tx.send(WorkerEvent::Finished(None));
        }
        0.0
    }

    fn fill_interleaved<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        convert: impl Fn(f32) -> T,
    ) {
        let ch = channels.max(1);
        for frame in output.chunks_mut(ch) {
            let value = convert(self.next_mono());
            frame.fill(value);
        }
    }
}

fn find_output_device(
    host: &cpal::Host,
    device_name: Option<&str>,
) -> JuResult<(cpal::Device, String)> {
    match device_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(requested) => {
            let mut devices = host.output_devices().map_err(|err| {
                JuError::AudioError(format!("failed to enumerate output devices: {err}"))
            })?;
            let found = devices.find(|dev| dev.name().ok().as_deref() == Some(requested));
            let device = found.ok_or_else(|| {
                JuError::AudioError(format!("output audio device '{requested}' not found"))
            })?;
            Ok((device, requested.to_string()))
        }
        None => {
            let device = host.default_output_device().ok_or_else(|| {
                JuError::AudioError("no default audio output device available".to_string())
            })?;
            let name = device
                .name()
                .unwrap_or_else(|_| "Default Output".to_string());
            Ok((device, name))
        }
    }
}

fn build_cpal_output_stream(
    device: &cpal::Device,
    stream_config: &StreamConfig,
    sample_format: SampleFormat,
    feed: PlaybackFeed,
    err_tx: mpsc::Sender<WorkerEvent>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = usize::from(stream_config.channels);
    let shared_feed = Arc::new(Mutex::new(feed));
    let err_fn = move |err: cpal::StreamError| {
        let _ = err_tx.send(WorkerEvent::Finished(Some(err.to_string())));
    };

    match sample_format {
        SampleFormat::F32 => {
            let feed = Arc::clone(&shared_feed);
            device.build_output_stream(
                stream_config,
                move |data: &mut [f32], _| {
                    if let Ok(mut guard) = feed.lock() {
                        guard.fill_interleaved(data, channels, |s| s.clamp(-1.0, 1.0));
                    } else {
                        data.fill(0.0);
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::I16 => {
            let feed = Arc::clone(&shared_feed);
            device.build_output_stream(
                stream_config,
                move |data: &mut [i16], _| {
                    if let Ok(mut guard) = feed.lock() {
                        guard.fill_interleaved(data, channels, |s| {
                            (s.clamp(-1.0, 1.0) * PCM16_SCALE).round() as i16
                        });
                    } else {
                        data.fill(0);
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let feed = Arc::clone(&shared_feed);
            device.build_output_stream(
                stream_config,
                move |data: &mut [u16], _| {
                    if let Ok(mut guard) = feed.lock() {
                        guard.fill_interleaved(data, channels, |s| {
                            ((s.clamp(-1.0, 1.0) * PCM16_SCALE) + U16_MIDPOINT).round() as u16
                        });
                    } else {
                        data.fill(u16::MAX / 2);
                    }
                },
                err_fn,
                None,
            )
        }
        _ => {
            let feed = Arc::clone(&shared_feed);
            device.build_output_stream(
                stream_config,
                move |data: &mut [f32], _| {
                    if let Ok(mut guard) = feed.lock() {
                        guard.fill_interleaved(data, channels, |s| s.clamp(-1.0, 1.0));
                    } else {
                        data.fill(0.0);
                    }
                },
                err_fn,
                None,
            )
        }
    }
}

fn enumerate_output_devices_on_current_thread() -> JuResult<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let default_name = host
        .default_output_device()
        .and_then(|device| device.name().ok());
    let devices = host.output_devices().map_err(|err| {
        JuError::AudioError(format!("failed to list audio output devices: {err}"))
    })?;

    let mut list = Vec::new();
    for device in devices {
        if let Ok(name) = device.name() {
            let is_default = default_name.as_deref() == Some(name.as_str());
            list.push(AudioDeviceInfo { name, is_default });
        }
    }
    Ok(list)
}

/// Live audio playback adapter backed by `cpal`.
pub struct CpalAudioPlayback {
    playing: Arc<AtomicBool>,
    active: Option<ActivePlaybackSession>,
}

impl CpalAudioPlayback {
    /// Creates a new idle [`CpalAudioPlayback`].
    pub fn new() -> Self {
        Self {
            playing: Arc::new(AtomicBool::new(false)),
            active: None,
        }
    }
}

impl Default for CpalAudioPlayback {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for CpalAudioPlayback {
    fn drop(&mut self) {
        self.stop_playback();
    }
}

impl AudioPlayback for CpalAudioPlayback {
    fn list_output_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        // Run WASAPI/CoreAudio enumeration on a fresh thread so Windows STA COM stays isolated.
        let worker = std::thread::Builder::new()
            .name("ju-audio-output-devices".to_string())
            .spawn(enumerate_output_devices_on_current_thread)
            .map_err(|err| {
                JuError::AudioError(format!("failed to spawn output device enumeration: {err}"))
            })?;
        worker.join().map_err(|_| {
            JuError::AudioError("output device enumeration thread panicked".to_string())
        })?
    }

    fn start_playback(
        &mut self,
        wav_bytes: &[u8],
        device_name: Option<&str>,
        on_finish: Option<PlaybackFinishCallback>,
    ) -> JuResult<()> {
        self.stop_playback();

        let (mono, src_rate) = decode_wav_pcm16_mono(wav_bytes)?;
        let requested_device = device_name.map(str::to_string);
        let playing_flag = Arc::clone(&self.playing);
        let (ready_tx, ready_rx) = mpsc::channel::<JuResult<()>>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        let worker_event_tx = event_tx.clone();

        // Keep cpal::Stream strictly inside the worker thread so CpalAudioPlayback stays Send + Sync.
        let worker = std::thread::Builder::new()
            .name("ju-audio-playback".to_string())
            .spawn(move || {
                let host = cpal::default_host();
                let (device, _resolved_name) =
                    match find_output_device(&host, requested_device.as_deref()) {
                        Ok(found) => found,
                        Err(err) => {
                            let _ = ready_tx.send(Err(err));
                            return;
                        }
                    };

                let supported_config = match device.default_output_config() {
                    Ok(cfg) => cfg,
                    Err(err) => {
                        let _ = ready_tx.send(Err(JuError::AudioError(format!(
                            "failed to query default output config: {err}"
                        ))));
                        return;
                    }
                };

                let sample_format = supported_config.sample_format();
                let stream_config: StreamConfig = supported_config.into();
                let dst_rate = stream_config.sample_rate.0;
                let resampled = resample_linear(&mono, src_rate, dst_rate);
                let feed = PlaybackFeed::new(resampled, dst_rate, worker_event_tx.clone());

                let stream = match build_cpal_output_stream(
                    &device,
                    &stream_config,
                    sample_format,
                    feed,
                    worker_event_tx,
                ) {
                    Ok(stream) => stream,
                    Err(err) => {
                        let _ = ready_tx.send(Err(JuError::AudioError(format!(
                            "failed to build audio output stream: {err}"
                        ))));
                        return;
                    }
                };

                if let Err(err) = stream.play() {
                    let _ = ready_tx.send(Err(JuError::AudioError(format!(
                        "failed to start audio playback stream: {err}"
                    ))));
                    return;
                }

                playing_flag.store(true, Ordering::SeqCst);
                let _ = ready_tx.send(Ok(()));

                let finish_reason = match event_rx.recv() {
                    Ok(WorkerEvent::Finished(err_opt)) => Some(err_opt),
                    Ok(WorkerEvent::Stop) | Err(_) => None,
                };

                drop(stream);
                playing_flag.store(false, Ordering::SeqCst);

                if let Some(err_opt) = finish_reason {
                    if let Some(cb) = on_finish {
                        cb(err_opt);
                    }
                }
            })
            .map_err(|err| {
                JuError::AudioError(format!("failed to spawn playback thread: {err}"))
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.active = Some(ActivePlaybackSession { event_tx, worker });
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = worker.join();
                Err(err)
            }
            Err(_) => {
                let _ = worker.join();
                Err(JuError::AudioError(
                    "audio playback worker exited unexpectedly".to_string(),
                ))
            }
        }
    }

    fn stop_playback(&mut self) {
        if let Some(session) = self.active.take() {
            let _ = session.event_tx.send(WorkerEvent::Stop);
            let _ = session.worker.join();
        }
        self.playing.store(false, Ordering::SeqCst);
    }

    fn is_playing(&self) -> bool {
        self.playing.load(Ordering::SeqCst)
    }
}

/// Recorded playback invocation captured by [`MockAudioPlayback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedPlaybackCall {
    pub device_name: Option<String>,
    pub wav_bytes: Vec<u8>,
}

/// Deterministic mock [`AudioPlayback`] for unit and integration tests.
pub struct MockAudioPlayback {
    devices: Vec<AudioDeviceInfo>,
    playing: bool,
    calls: Vec<RecordedPlaybackCall>,
    stop_count: usize,
    fail_on_start: Option<String>,
}

impl MockAudioPlayback {
    /// Creates a [`MockAudioPlayback`] returning `devices` from `list_output_devices`.
    pub fn new(devices: Vec<AudioDeviceInfo>) -> Self {
        Self {
            devices,
            playing: false,
            calls: Vec::new(),
            stop_count: 0,
            fail_on_start: None,
        }
    }

    /// Configures `start_playback` to fail with `message`.
    pub fn set_fail_on_start(&mut self, message: Option<String>) {
        self.fail_on_start = message;
    }

    /// Returns all recorded `start_playback` calls.
    pub fn recorded_calls(&self) -> &[RecordedPlaybackCall] {
        &self.calls
    }

    /// Returns how many times `stop_playback` was called.
    pub fn stop_count(&self) -> usize {
        self.stop_count
    }
}

impl AudioPlayback for MockAudioPlayback {
    fn list_output_devices(&self) -> JuResult<Vec<AudioDeviceInfo>> {
        Ok(self.devices.clone())
    }

    fn start_playback(
        &mut self,
        wav_bytes: &[u8],
        device_name: Option<&str>,
        _on_finish: Option<PlaybackFinishCallback>,
    ) -> JuResult<()> {
        if let Some(msg) = &self.fail_on_start {
            return Err(JuError::AudioError(msg.clone()));
        }
        let _ = decode_wav_pcm16_mono(wav_bytes)?;
        self.calls.push(RecordedPlaybackCall {
            device_name: device_name.map(str::to_string),
            wav_bytes: wav_bytes.to_vec(),
        });
        self.playing = true;
        Ok(())
    }

    fn stop_playback(&mut self) {
        self.stop_count += 1;
        self.playing = false;
    }

    fn is_playing(&self) -> bool {
        self.playing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_linear_keeps_same_rate_and_scales_length() {
        let input = vec![0.0_f32, 0.5, 1.0, 0.5, 0.0];
        assert_eq!(resample_linear(&input, 16_000, 16_000), input);
        assert!(resample_linear(&[], 16_000, 48_000).is_empty());

        let upsampled = resample_linear(&[0.0_f32, 1.0], 16_000, 48_000);
        assert_eq!(upsampled.len(), 6);
        assert!((upsampled[0] - 0.0).abs() < 1e-6);
        assert!((upsampled[5] - 1.0).abs() < 1e-6);
    }
}
