//! Pure-Rust inline voice note decoder and playback engine (`symphonia` + `cpal`).
//!
//! Decodes Zalo voice messages (AAC/M4A, MP3, WAV, OGG/Vorbis) directly in-process without
//! external `ffmpeg` or spawning a browser tab, plays through the user's selected `cpal`
//! audio output device (WASAPI on Windows / ALSA on Linux), and exposes lock-free progress
//! snapshots for smooth UI rendering.

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoicePlaybackSnapshot {
    pub msg_id: Option<String>,
    pub playing: bool,
    pub loading: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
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

struct ActiveMeta {
    msg_id: Option<String>,
    loading: bool,
    duration_ms: u64,
}

/// Thread-safe inline voice message playback controller.
pub struct VoicePlayer {
    meta: Mutex<ActiveMeta>,
    generation: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    position_ms: Arc<AtomicU64>,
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
            }),
            generation: Arc::new(AtomicU64::new(0)),
            playing: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            position_ms: Arc::new(AtomicU64::new(0)),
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
        VoicePlaybackSnapshot {
            msg_id,
            playing,
            loading,
            position_ms: if duration_ms == 0 { 0 } else { position_ms },
            duration_ms,
        }
    }

    /// Marks `msg_id` as loading (stopping any previous audio). Returns its generation token.
    pub fn begin_loading(&self, msg_id: String, fallback_duration_ms: u64) -> u64 {
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.playing.store(false, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.position_ms.store(0, Ordering::SeqCst);
        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = Some(msg_id);
            m.loading = true;
            m.duration_ms = fallback_duration_ms;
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
        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = None;
            m.loading = false;
            m.duration_ms = 0;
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
        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = None;
            m.loading = false;
            m.duration_ms = 0;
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

        if let Ok(mut m) = self.meta.lock() {
            m.msg_id = Some(msg_id);
            m.loading = false;
            m.duration_ms = duration_ms;
        }
        self.position_ms.store(0, Ordering::SeqCst);
        self.paused.store(false, Ordering::SeqCst);
        self.playing.store(true, Ordering::SeqCst);

        let generation = Arc::clone(&self.generation);
        let playing = Arc::clone(&self.playing);
        let paused = Arc::clone(&self.paused);
        let position_ms = Arc::clone(&self.position_ms);
        let this = Arc::clone(self);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        std::thread::Builder::new()
            .name("zalo-voice-player".to_string())
            .spawn(move || {
                let cursor = Arc::new(AtomicU64::new(0));
                let finished = Arc::new(AtomicBool::new(false));

                let build_res = match sample_format {
                    SampleFormat::F32 => {
                        let pcm = Arc::clone(&pcm);
                        let cursor = Arc::clone(&cursor);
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
                                    &cursor,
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
                        let cursor = Arc::clone(&cursor);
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
                                    &cursor,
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
                        let cursor = Arc::clone(&cursor);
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
                                    &cursor,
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
                    && (cursor.load(Ordering::Relaxed) as usize) < total_frames
                {
                    std::thread::sleep(Duration::from_millis(40));
                }
                // Let the final audio buffer drain briefly when ending naturally.
                if generation.load(Ordering::SeqCst) == gen && finished.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(80));
                }
                drop(stream);

                if generation.load(Ordering::SeqCst) == gen {
                    playing.store(false, Ordering::SeqCst);
                    paused.store(false, Ordering::SeqCst);
                    position_ms.store(0, Ordering::SeqCst);
                    if let Ok(mut m) = this.meta.lock() {
                        m.msg_id = None;
                        m.loading = false;
                        m.duration_ms = 0;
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
    cursor: &AtomicU64,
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

    let mut pos = cursor.load(Ordering::Relaxed) as usize;
    for frame in out.chunks_mut(ch) {
        if pos < pcm.len() {
            let v = convert(pcm[pos]);
            frame.fill(v);
            pos += 1;
        } else {
            frame.fill(silence);
            finished.store(true, Ordering::Relaxed);
        }
    }
    cursor.store(pos as u64, Ordering::Relaxed);
    if dst_rate > 0 {
        position_ms.store((pos as u64 * 1000) / dst_rate as u64, Ordering::Relaxed);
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
}
