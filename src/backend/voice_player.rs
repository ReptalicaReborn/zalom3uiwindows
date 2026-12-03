//! Pure-Rust inline voice note decoder and playback engine (`symphonia` + `cpal`).
//!
//! Decodes Zalo voice messages (AAC/M4A, MP3, WAV, OGG/Vorbis) directly in-process without
//! external `ffmpeg` or spawning a browser tab, plays through the user's selected `cpal`
//! audio output device (WASAPI on Windows / ALSA on Linux), and exposes lock-free progress
//! snapshots for smooth UI rendering.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Safety cap: 15 minutes at 48 kHz mono (~172 MiB f32 max) to prevent memory bombs.
const MAX_DECODED_SAMPLES: usize = 48_000 * 60 * 15;

/// Decoded mono `f32` PCM ready for `cpal` playback.
#[derive(Debug, Clone)]
pub struct DecodedAudio {
    pub samples_mono: Vec<f32>,
    pub sample_rate: u32,
    pub duration_ms: u64,
}

/// UI-facing snapshot of inline voice playback state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoicePlaybackSnapshot {
    pub msg_id: Option<String>,
    pub playing: bool,
    pub loading: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    /// Playback speed percentage (`100` = 1.0×, `150` = 1.5×, `200` = 2.0×).
    pub speed_x100: u32,
}

impl Default for VoicePlaybackSnapshot {
    fn default() -> Self {
        Self {
            msg_id: None,
            playing: false,
            loading: false,
            position_ms: 0,
            duration_ms: 0,
            speed_x100: 100,
        }
    }
}

/// Decodes raw audio bytes (M4A/AAC, MP3, WAV, OGG/Vorbis) into mono `f32` PCM.
pub fn decode_audio_bytes(bytes: &[u8], hint_ext: Option<&str>) -> Result<DecodedAudio, String> {
    if bytes.is_empty() {
        return Err("Voice note payload is empty".to_string());
    }

    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = hint_ext.map(str::trim).filter(|e| !e.is_empty()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Unsupported voice note format: {e}"))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "Voice note contains no decodable audio track".to_string())?;
    let track_id = track.id;
    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(0);

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Unsupported voice codec: {e}"))?;

    let mut samples_mono: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => {
                if !samples_mono.is_empty() {
                    break;
                }
                return Err(format!("Failed reading voice packet: {err}"));
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(err) => {
                if !samples_mono.is_empty() {
                    break;
                }
                return Err(format!("Voice decode error: {err}"));
            }
        };

        let spec = *decoded.spec();
        if sample_rate == 0 {
            sample_rate = spec.rate;
        }
        let channels = spec.channels.count().max(1);

        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if buf.capacity() < decoded.capacity() * channels {
            *buf = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let interleaved = buf.samples();

        if channels == 1 {
            let take = (MAX_DECODED_SAMPLES.saturating_sub(samples_mono.len())).min(interleaved.len());
            samples_mono.extend_from_slice(&interleaved[..take]);
        } else {
            let inv = 1.0 / channels as f32;
            for frame in interleaved.chunks_exact(channels) {
                if samples_mono.len() >= MAX_DECODED_SAMPLES {
                    break;
                }
                let sum: f32 = frame.iter().copied().sum();
                samples_mono.push(sum * inv);
            }
        }

        if samples_mono.len() >= MAX_DECODED_SAMPLES {
            break;
        }
    }

    if samples_mono.is_empty() || sample_rate == 0 {
        return Err("Voice note decoded to 0 audio samples".to_string());
    }

    let duration_ms = ((samples_mono.len() as u128 * 1000) / sample_rate as u128) as u64;
    Ok(DecodedAudio {
        samples_mono,
        sample_rate,
        duration_ms,
    })
}

/// Infers a file extension hint from a media URL path (e.g. `.m4a`, `.aac`, `.mp3`, `.wav`, `.ogg`).
pub fn infer_audio_extension(url: &str) -> Option<&str> {
    let path = url.split('?').next().unwrap_or(url);
    let ext = path.rsplit('.').next()?;
    let lower = ext.trim();
    if lower.len() <= 5 && lower.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(lower)
    } else {
        None
    }
}

/// Linearly resamples mono `f32` PCM from `src_rate` to `dst_rate`.
pub fn resample_linear_f32(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 || src_rate == dst_rate {
        return input.to_vec();
    }
    let out_len = ((input.len() as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let ratio = src_rate as f64 / dst_rate as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let s0 = input[idx.min(input.len() - 1)];
        let s1 = input[(idx + 1).min(input.len() - 1)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

/// Samples `pcm` at fractional frame position `pos` using linear interpolation.
/// Returns `None` once `pos` reaches or passes the end of `pcm`.
pub fn sample_linear_at(pcm: &[f32], pos: f64) -> Option<f32> {
    if pcm.is_empty() || !pos.is_finite() || pos < 0.0 {
        return None;
    }
    let idx = pos as usize;
    if idx >= pcm.len() {
        return None;
    }
    let frac = (pos - idx as f64) as f32;
    let s0 = pcm[idx];
    let s1 = pcm.get(idx + 1).copied().unwrap_or(s0);
    Some(s0 + (s1 - s0) * frac)
}

struct ActiveMeta {
    msg_id: Option<String>,
    loading: bool,
    duration_ms: u64,
    total_frames: usize,
}

/// Thread-safe inline voice message playback controller.
pub struct VoicePlayer {
    meta: Mutex<ActiveMeta>,
    generation: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    position_ms: Arc<AtomicU64>,
    /// Playback speed percentage (`100` = 1.0×, `150` = 1.5×, `200` = 2.0×).
    speed_x100: Arc<AtomicU32>,
    /// Lock-free fractional sample cursor stored as `f64::to_bits()`.
    cursor_bits: Arc<AtomicU64>,
    /// Set only when playback reaches end-of-stream naturally (never on manual `stop()` or preemption).
    finished_msg_id: Mutex<Option<String>>,
}

impl Default for VoicePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl VoicePlayer {
    pub fn new() -> Self {
        Self {
            meta: Mutex::new(ActiveMeta {
                msg_id: None,
                loading: false,
                duration_ms: 0,
                total_frames: 0,
            }),
            generation: Arc::new(AtomicU64::new(0)),
            playing: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            position_ms: Arc::new(AtomicU64::new(0)),
            speed_x100: Arc::new(AtomicU32::new(100)),
            cursor_bits: Arc::new(AtomicU64::new(0.0_f64.to_bits())),
            finished_msg_id: Mutex::new(None),
        }
    }

    /// Returns a lock-light snapshot of the current playback state for UI rendering.
    pub fn snapshot(&self) -> VoicePlaybackSnapshot {
        let (msg_id, loading, duration_ms) = self
            .meta
            .lock()
            .map(|m| (m.msg_id.clone(), m.loading, m.duration_ms))
            .unwrap_or((None, false, 0));
        let playing = self.playing.load(Ordering::Relaxed) && !self.paused.load(Ordering::Relaxed);
        let position_ms = self.position_ms.load(Ordering::Relaxed).min(duration_ms.max(1));
        let speed_x100 = self.speed_x100.load(Ordering::Relaxed);
        VoicePlaybackSnapshot {
            msg_id,
            playing,
            loading,
            position_ms: if duration_ms == 0 { 0 } else { position_ms },
            duration_ms,
            speed_x100,
        }
    }

    /// Returns the current playback speed percentage (`100`, `150`, or `200`).
    pub fn speed_x100(&self) -> u32 {
        self.speed_x100.load(Ordering::Relaxed)
    }

    /// Cycles playback speed through `100` (1×) → `150` (1.5×) → `200` (2×) → `100`
    /// and returns the new speed percentage. Takes effect live without restarting the stream.
    pub fn cycle_speed(&self) -> u32 {
        let mut cur = self.speed_x100.load(Ordering::SeqCst);
        loop {
            let next = match cur {
                100 => 150,
                150 => 200,
                _ => 100,
            };
            match self
                .speed_x100
                .compare_exchange(cur, next, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return next,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Seeks the active voice note to `fraction` (`0.0..=1.0`) if `msg_id` matches and is loaded.
    /// Returns `true` if the seek was applied.
    pub fn seek_fraction(&self, msg_id: &str, fraction: f32) -> bool {
        if !self.playing.load(Ordering::SeqCst) {
            return false;
        }
        let (total_frames, duration_ms) = match self.meta.lock() {
            Ok(m) if m.msg_id.as_deref() == Some(msg_id) && !m.loading => {
                (m.total_frames, m.duration_ms)
            }
            _ => return false,
        };
        let frac = if fraction.is_finite() {
            fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let target_pos = ((total_frames as f64) * (frac as f64)).clamp(0.0, total_frames as f64);
        let target_ms = ((duration_ms as f64) * (frac as f64))
            .round()
            .clamp(0.0, duration_ms as f64) as u64;
        self.cursor_bits.store(target_pos.to_bits(), Ordering::SeqCst);
        self.position_ms.store(target_ms, Ordering::SeqCst);
        true
    }

    /// Consumes the `msg_id` of the voice message that most recently finished playing naturally.
    /// Returns `None` if nothing ended naturally (manual `stop()` or preemption never sets this).
    pub fn take_finished_msg_id(&self) -> Option<String> {
        self.finished_msg_id
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Marks `msg_id` as loading (stopping any previous audio). Returns its generation token.
    pub fn begin_loading(&self, msg_id: String, fallback_duration_ms: u64) -> u64 {
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.playing.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.position_ms.store(0, Ordering::SeqCst);
        self.cursor_bits.store(0.0_f64.to_bits(), Ordering::SeqCst);
        if let Ok(mut fin) = self.finished_msg_id.lock() {
            *fin = None;
        }
        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = Some(msg_id);
            m.loading = true;
            m.duration_ms = fallback_duration_ms;
            m.total_frames = 0;
        }
        gen
    }

    /// Clears loading state if `gen` is still current (used on download/decode failure).
    pub fn fail_loading(&self, gen: u64) {
        if self.generation.load(Ordering::SeqCst) != gen {
            return;
        }
        self.playing.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.position_ms.store(0, Ordering::SeqCst);
        self.cursor_bits.store(0.0_f64.to_bits(), Ordering::SeqCst);
        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = None;
            m.loading = false;
            m.duration_ms = 0;
            m.total_frames = 0;
        }
    }

    /// Toggles pause/resume if `msg_id` is currently loaded & active. Returns `true` if handled.
    pub fn toggle_pause_if_active(&self, msg_id: &str) -> bool {
        let is_active = self
            .meta
            .lock()
            .map(|m| m.msg_id.as_deref() == Some(msg_id) && !m.loading)
            .unwrap_or(false);
        if !is_active || !self.playing.load(Ordering::SeqCst) {
            return false;
        }
        let was_paused = self.paused.load(Ordering::SeqCst);
        self.paused.store(!was_paused, Ordering::SeqCst);
        true
    }

    /// Stops any active voice playback and releases the audio device immediately.
    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.playing.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.position_ms.store(0, Ordering::SeqCst);
        self.cursor_bits.store(0.0_f64.to_bits(), Ordering::SeqCst);
        if let Ok(mut fin) = self.finished_msg_id.lock() {
            *fin = None;
        }
        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = None;
            m.loading = false;
            m.duration_ms = 0;
            m.total_frames = 0;
        }
    }

    /// Starts playing `audio` for `msg_id` if `gen` is still the active generation.
    pub fn play_decoded(
        self: &Arc<Self>,
        gen: u64,
        msg_id: String,
        audio: DecodedAudio,
        preferred_output: Option<&str>,
    ) -> Result<(), String> {
        if self.generation.load(Ordering::SeqCst) != gen {
            return Ok(());
        }

        let host = cpal::default_host();
        let device = preferred_output
            .and_then(|wanted| {
                host.output_devices()
                    .ok()?
                    .find(|d| d.name().ok().as_deref() == Some(wanted))
            })
            .or_else(|| host.default_output_device())
            .ok_or_else(|| "No audio output device available".to_string())?;

        let supported = device
            .default_output_config()
            .map_err(|e| format!("Failed to query audio output config: {e}"))?;
        let dst_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let stream_config: cpal::StreamConfig = supported.into();

        let pcm = Arc::new(resample_linear_f32(
            &audio.samples_mono,
            audio.sample_rate,
            dst_rate,
        ));
        let total_frames = pcm.len();
        let duration_ms = audio.duration_ms;
        let finished_id = msg_id.clone();

        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = Some(msg_id);
            m.loading = false;
            m.duration_ms = duration_ms;
            m.total_frames = total_frames;
        }
        self.cursor_bits.store(0.0_f64.to_bits(), Ordering::SeqCst);
        self.position_ms.store(0, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.playing.store(true, Ordering::SeqCst);

        let generation = Arc::clone(&self.generation);
        let playing = Arc::clone(&self.playing);
        let paused = Arc::clone(&self.paused);
        let position_ms = Arc::clone(&self.position_ms);
        let speed_x100 = Arc::clone(&self.speed_x100);
        let cursor_bits = Arc::clone(&self.cursor_bits);
        let this = Arc::clone(self);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("zalo-voice-player".to_string())
            .spawn(move || {
                let finished = Arc::new(AtomicBool::new(false));

                let build_res = match sample_format {
                    SampleFormat::F32 => {
                        let pcm = Arc::clone(&pcm);
                        let cursor_bits = Arc::clone(&cursor_bits);
                        let speed_x100 = Arc::clone(&speed_x100);
                        let paused = Arc::clone(&paused);
                        let generation = Arc::clone(&generation);
                        let position_ms = Arc::clone(&position_ms);
                        let finished = Arc::clone(&finished);
                        device.build_output_stream(
                            &stream_config,
                            move |data: &mut [f32], _| {
                                fill_output(
                                    data,
                                    channels,
                                    &pcm,
                                    dst_rate,
                                    gen,
                                    &generation,
                                    &paused,
                                    &speed_x100,
                                    &cursor_bits,
                                    &position_ms,
                                    &finished,
                                    |s| s.clamp(-1.0, 1.0),
                                    0.0_f32,
                                );
                            },
                            |err| tracing::warn!("Voice playback stream error: {err}"),
                            None,
                        )
                    }
                    SampleFormat::I16 => {
                        let pcm = Arc::clone(&pcm);
                        let cursor_bits = Arc::clone(&cursor_bits);
                        let speed_x100 = Arc::clone(&speed_x100);
                        let paused = Arc::clone(&paused);
                        let generation = Arc::clone(&generation);
                        let position_ms = Arc::clone(&position_ms);
                        let finished = Arc::clone(&finished);
                        device.build_output_stream(
                            &stream_config,
                            move |data: &mut [i16], _| {
                                fill_output(
                                    data,
                                    channels,
                                    &pcm,
                                    dst_rate,
                                    gen,
                                    &generation,
                                    &paused,
                                    &speed_x100,
                                    &cursor_bits,
                                    &position_ms,
                                    &finished,
                                    |s| (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16,
                                    0_i16,
                                );
                            },
                            |err| tracing::warn!("Voice playback stream error: {err}"),
                            None,
                        )
                    }
                    SampleFormat::U16 => {
                        let pcm = Arc::clone(&pcm);
                        let cursor_bits = Arc::clone(&cursor_bits);
                        let speed_x100 = Arc::clone(&speed_x100);
                        let paused = Arc::clone(&paused);
                        let generation = Arc::clone(&generation);
                        let position_ms = Arc::clone(&position_ms);
                        let finished = Arc::clone(&finished);
                        device.build_output_stream(
                            &stream_config,
                            move |data: &mut [u16], _| {
                                fill_output(
                                    data,
                                    channels,
                                    &pcm,
                                    dst_rate,
                                    gen,
                                    &generation,
                                    &paused,
                                    &speed_x100,
                                    &cursor_bits,
                                    &position_ms,
                                    &finished,
                                    |s| ((s.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16,
                                    u16::MAX / 2,
                                );
                            },
                            |err| tracing::warn!("Voice playback stream error: {err}"),
                            None,
                        )
                    }
                    other => {
                        let _ = ready_tx.send(Err(format!(
                            "Unsupported audio output sample format: {other:?}"
                        )));
                        return;
                    }
                };

                let stream = match build_res {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("Failed to open audio output: {e}")));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(format!("Failed to start audio playback: {e}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));

                // Wait until playback reaches end-of-buffer or is preempted by a new generation.
                while generation.load(Ordering::SeqCst) == gen
                    && !finished.load(Ordering::SeqCst)
                    && f64::from_bits(cursor_bits.load(Ordering::Relaxed)) < total_frames as f64
                {
                    std::thread::sleep(Duration::from_millis(40));
                }
                let ended_naturally = generation.load(Ordering::SeqCst) == gen
                    && (finished.load(Ordering::SeqCst)
                        || f64::from_bits(cursor_bits.load(Ordering::Relaxed))
                            >= total_frames as f64);
                // Let the final audio buffer drain briefly when ending naturally.
                if ended_naturally {
                    std::thread::sleep(Duration::from_millis(80));
                }
                drop(stream);

                if generation.load(Ordering::SeqCst) == gen {
                    playing.store(false, Ordering::SeqCst);
                    paused.store(false, Ordering::SeqCst);
                    position_ms.store(0, Ordering::SeqCst);
                    cursor_bits.store(0.0_f64.to_bits(), Ordering::SeqCst);
                    if let Ok(mut m) = this.meta.lock() {
                        m.msg_id = None;
                        m.loading = false;
                        m.duration_ms = 0;
                        m.total_frames = 0;
                    }
                    if ended_naturally {
                        if let Ok(mut fin) = this.finished_msg_id.lock() {
                            *fin = Some(finished_id);
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn voice playback thread: {e}"))?;

        ready_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Timed out starting audio output stream".to_string())?
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_output<T: Copy>(
    out: &mut [T],
    channels: usize,
    pcm: &[f32],
    dst_rate: u32,
    gen: u64,
    generation: &AtomicU64,
    paused: &AtomicBool,
    speed_x100: &AtomicU32,
    cursor_bits: &AtomicU64,
    position_ms: &AtomicU64,
    finished: &AtomicBool,
    convert: impl Fn(f32) -> T,
    silence: T,
) {
    let ch = channels.max(1);
    if generation.load(Ordering::Relaxed) != gen || paused.load(Ordering::Relaxed) {
        out.fill(silence);
        return;
    }

    let start_bits = cursor_bits.load(Ordering::Acquire);
    let mut pos = f64::from_bits(start_bits);
    if !pos.is_finite() || pos < 0.0 {
        pos = 0.0;
    }
    let step = (speed_x100.load(Ordering::Relaxed).clamp(50, 400) as f64) / 100.0;

    for frame in out.chunks_mut(ch) {
        if let Some(sample) = sample_linear_at(pcm, pos) {
            let v = convert(sample);
            frame.fill(v);
            pos += step;
        } else {
            frame.fill(silence);
            finished.store(true, Ordering::Relaxed);
        }
    }

    let clamped_pos = pos.min(pcm.len() as f64);
    let end_bits = clamped_pos.to_bits();
    if generation.load(Ordering::Acquire) == gen
        && cursor_bits
            .compare_exchange(start_bits, end_bits, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        && dst_rate > 0
    {
        let ms = ((clamped_pos * 1000.0) / dst_rate as f64) as u64;
        position_ms.store(ms, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generates a valid 16-bit mono RIFF/WAVE payload in memory (`duration_ms` sine tone).
    fn synth_wav(sample_rate: u32, duration_ms: u32) -> Vec<u8> {
        let num_samples = (sample_rate * duration_ms / 1000) as usize;
        let data_bytes = (num_samples * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let sample = ((t * 440.0 * std::f32::consts::TAU).sin() * 16000.0) as i16;
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    /// Primes a `VoicePlayer` as actively playing in-memory without opening an OS audio device.
    fn prime_active(player: &VoicePlayer, msg_id: &str, duration_ms: u64, total_frames: usize) {
        if let Ok(mut m) = player.meta.lock() {
            m.msg_id = Some(msg_id.to_string());
            m.loading = false;
            m.duration_ms = duration_ms;
            m.total_frames = total_frames;
        }
        player.cursor_bits.store(0.0_f64.to_bits(), Ordering::SeqCst);
        player.position_ms.store(0, Ordering::SeqCst);
        player.paused.store(false, Ordering::SeqCst);
        player.playing.store(true, Ordering::SeqCst);
    }

    #[test]
    fn decodes_wav_voice_note_and_computes_duration() {
        let wav = synth_wav(16_000, 500);
        let decoded = decode_audio_bytes(&wav, Some("wav")).expect("wav decodes cleanly");
        assert_eq!(decoded.sample_rate, 16_000);
        assert_eq!(decoded.samples_mono.len(), 8_000);
        assert_eq!(decoded.duration_ms, 500);
        assert!(decoded.samples_mono.iter().any(|&s| s.abs() > 0.2));
    }

    #[test]
    fn rejects_empty_and_corrupt_audio_cleanly() {
        assert!(decode_audio_bytes(&[], None).is_err());
        assert!(decode_audio_bytes(b"not an audio file at all", Some("m4a")).is_err());
    }

    #[test]
    fn resamples_mono_f32_cleanly_up_and_down() {
        let src: Vec<f32> = (0..160).map(|i| i as f32 / 160.0).collect();
        let up = resample_linear_f32(&src, 16_000, 48_000);
        assert_eq!(up.len(), 480);
        let down = resample_linear_f32(&up, 48_000, 16_000);
        assert_eq!(down.len(), 160);
    }

    #[test]
    fn player_loading_pause_and_stop_state_transitions() {
        let player = VoicePlayer::new();
        assert_eq!(player.snapshot().msg_id, None);
        let gen = player.begin_loading("m1".to_string(), 12_000);
        let snap = player.snapshot();
        assert_eq!(snap.msg_id.as_deref(), Some("m1"));
        assert!(snap.loading);
        assert!(!snap.playing);
        assert_eq!(snap.duration_ms, 12_000);

        player.fail_loading(gen);
        assert_eq!(player.snapshot().msg_id, None);
        assert!(!player.snapshot().loading);

        assert_eq!(infer_audio_extension("https://cdn.zalo.me/v/voice.m4a?sig=1"), Some("m4a"));
        assert_eq!(infer_audio_extension("https://cdn.zalo.me/v/audio.mp3"), Some("mp3"));
    }

    #[test]
    fn snapshot_default_speed_is_100() {
        let snap = VoicePlaybackSnapshot::default();
        assert_eq!(snap.speed_x100, 100);
        assert_eq!(snap.msg_id, None);
        assert!(!snap.playing);
        assert!(!snap.loading);
    }

    #[test]
    fn cycle_speed_rotates_100_150_200_100() {
        let player = VoicePlayer::new();
        assert_eq!(player.snapshot().speed_x100, 100);
        assert_eq!(player.cycle_speed(), 150);
        assert_eq!(player.snapshot().speed_x100, 150);
        assert_eq!(player.cycle_speed(), 200);
        assert_eq!(player.snapshot().speed_x100, 200);
        assert_eq!(player.cycle_speed(), 100);
        assert_eq!(player.snapshot().speed_x100, 100);
    }

    #[test]
    fn seek_fraction_updates_cursor_and_clamps_bounds() {
        let player = VoicePlayer::new();
        // Inactive player ignores seek.
        assert!(!player.seek_fraction("m1", 0.5));

        // Loading player ignores seek.
        let _gen = player.begin_loading("m1".to_string(), 10_000);
        assert!(!player.seek_fraction("m1", 0.5));

        // Active player accepts seek for matching msg_id and rejects mismatched msg_id.
        prime_active(&player, "m1", 10_000, 480_000);
        assert!(!player.seek_fraction("other", 0.5));

        assert!(player.seek_fraction("m1", 0.5));
        assert_eq!(player.snapshot().position_ms, 5_000);
        assert!((f64::from_bits(player.cursor_bits.load(Ordering::SeqCst)) - 240_000.0).abs() < 1e-6);

        // Out-of-bounds fractions clamp cleanly to 0.0..=1.0.
        assert!(player.seek_fraction("m1", -0.4));
        assert_eq!(player.snapshot().position_ms, 0);
        assert_eq!(f64::from_bits(player.cursor_bits.load(Ordering::SeqCst)), 0.0);

        assert!(player.seek_fraction("m1", 2.5));
        assert_eq!(player.snapshot().position_ms, 10_000);
        assert!((f64::from_bits(player.cursor_bits.load(Ordering::SeqCst)) - 480_000.0).abs() < 1e-6);

        // Non-finite input safely clamps to 0.
        assert!(player.seek_fraction("m1", f32::NAN));
        assert_eq!(player.snapshot().position_ms, 0);
        assert_eq!(f64::from_bits(player.cursor_bits.load(Ordering::SeqCst)), 0.0);
    }

    #[test]
    fn sample_linear_at_interpolates_and_bounds() {
        let pcm = [0.0_f32, 0.4, 1.0, 0.2];
        assert_eq!(sample_linear_at(&[], 0.0), None);
        assert_eq!(sample_linear_at(&pcm, -0.5), None);
        assert_eq!(sample_linear_at(&pcm, f64::NAN), None);
        assert_eq!(sample_linear_at(&pcm, 4.0), None);

        assert!((sample_linear_at(&pcm, 0.0).unwrap() - 0.0).abs() < 1e-6);
        assert!((sample_linear_at(&pcm, 0.5).unwrap() - 0.2).abs() < 1e-6);
        assert!((sample_linear_at(&pcm, 1.5).unwrap() - 0.7).abs() < 1e-6);
        // Past final sample index interpolates cleanly against the final sample.
        assert!((sample_linear_at(&pcm, 3.5).unwrap() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn fill_output_advances_at_playback_speed_and_tracks_position_ms() {
        // Linear ramp 0..1000 at 1000 Hz (1000 ms total).
        let pcm: Vec<f32> = (0..1000).map(|i| i as f32 / 1000.0).collect();
        let gen = 1_u64;
        let generation = AtomicU64::new(gen);
        let paused = AtomicBool::new(false);
        let speed_x100 = AtomicU32::new(150); // 1.5×
        let cursor_bits = AtomicU64::new(0.0_f64.to_bits());
        let position_ms = AtomicU64::new(0);
        let finished = AtomicBool::new(false);

        // 200 output frames at 1.5× consumes 300 source samples -> 300 ms audio timeline.
        let mut out = vec![0.0_f32; 200 * 2]; // stereo
        fill_output(
            &mut out,
            2,
            &pcm,
            1_000,
            gen,
            &generation,
            &paused,
            &speed_x100,
            &cursor_bits,
            &position_ms,
            &finished,
            |s| s,
            0.0,
        );
        assert!(!finished.load(Ordering::Relaxed));
        assert!((out[0] - 0.0).abs() < 1e-6); // pos = 0.0
        assert!((out[1] - 0.0).abs() < 1e-6);
        assert!((out[2] - 0.0015).abs() < 1e-5); // pos = 1.5 -> interpolated 1.5/1000
        assert!((f64::from_bits(cursor_bits.load(Ordering::Relaxed)) - 300.0).abs() < 1e-6);
        assert_eq!(position_ms.load(Ordering::Relaxed), 300);

        // Switch live to 2.0×: 400 output frames advances by 800 samples, hitting end (1000).
        speed_x100.store(200, Ordering::Relaxed);
        let mut out2 = vec![0.0_f32; 400]; // mono
        fill_output(
            &mut out2,
            1,
            &pcm,
            1_000,
            gen,
            &generation,
            &paused,
            &speed_x100,
            &cursor_bits,
            &position_ms,
            &finished,
            |s| s,
            0.0,
        );
        assert!(finished.load(Ordering::Relaxed));
        assert!((out2[0] - 0.3).abs() < 1e-5); // starts right where 1.5× left off
        assert_eq!(out2[399], 0.0); // silence after end-of-buffer
        assert_eq!(position_ms.load(Ordering::Relaxed), 1_000);
    }

    #[test]
    fn take_finished_msg_id_consumes_once_and_stop_clears_it() {
        let player = VoicePlayer::new();
        assert_eq!(player.take_finished_msg_id(), None);

        if let Ok(mut fin) = player.finished_msg_id.lock() {
            *fin = Some("m42".to_string());
        }
        assert_eq!(player.take_finished_msg_id().as_deref(), Some("m42"));
        assert_eq!(player.take_finished_msg_id(), None);

        // Manual stop clears any pending finished notification.
        if let Ok(mut fin) = player.finished_msg_id.lock() {
            *fin = Some("m99".to_string());
        }
        player.stop();
        assert_eq!(player.take_finished_msg_id(), None);
    }
}
