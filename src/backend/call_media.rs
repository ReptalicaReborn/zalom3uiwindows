//! Native 1:1 Voice & Video Call Engine + Chat Voice Message Recorder.
//!
//! Uses:
//! - `cpal` (WASAPI on Windows / ALSA on Linux) for microphone capture & speaker playback
//! - pure-Rust `mousiki` (Opus 16 kHz mono, 20 ms / 320-sample VOIP frames, ~20 kbps)
//! - bundled `openh264` (H.264 Annex B decode → RGBA8 frames + RGBA8 → Annex B encode)
//! - `crate::utils::JitterBuffer` (16-bit wrapping RTP reordering + PLC)
//! - RIFF/WAVE `CallRecorder` for optional call recording and chat voice messages.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use futures_util::{SinkExt, StreamExt};
use openh264::decoder::Decoder as H264Decoder;
use openh264::encoder::{
    BitRate, Encoder as H264Encoder, EncoderConfig as H264EncoderConfig, FrameRate, FrameType,
    RateControlMode, UsageType,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};
use tokio::sync::{broadcast, mpsc, watch, Mutex as TokioMutex};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, Message as WsMessage,
};
use zalo_server::embedded::{AudioPoll, EmbeddedAudio, EmbeddedCore};

use crate::backend::core_manager::sanitize_filename;
use crate::backend::BackendEvent;
use crate::utils::JitterBuffer;

/// Zalỏ call audio format: 16 kHz mono, 20 ms frames (320 samples), 20 kbps VOIP.
pub const CALL_SAMPLE_RATE: u32 = 16_000;
pub const CALL_CHANNELS: u16 = 1;
pub const CALL_FRAME_SAMPLES: usize = 320;
pub const CALL_BITRATE_BPS: i32 = 20_000;
const WAV_BITS_PER_SAMPLE: u16 = 16;
const MAX_MIC_MIX_SAMPLES: usize = CALL_SAMPLE_RATE as usize / 2;

/// Latest decoded remote video frame stored in `NativeCallEngine`.
#[derive(Debug, Clone)]
pub struct CallVideoFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// Safe, lock-free single-producer single-consumer ring buffer for 16-bit PCM samples.
pub(crate) struct PcmRingBuffer {
    buf: Box<[AtomicI16]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl PcmRingBuffer {
    pub(crate) fn new(min_capacity: usize) -> Self {
        let cap = min_capacity.next_power_of_two().max(64);
        let mut storage = Vec::with_capacity(cap);
        storage.resize_with(cap, || AtomicI16::new(0));
        Self {
            buf: storage.into_boxed_slice(),
            mask: cap - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    pub(crate) fn push_slice(&self, samples: &[i16]) -> usize {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let cap = self.buf.len();
        let avail = cap.saturating_sub(tail.wrapping_sub(head));
        let count = samples.len().min(avail);
        if count == 0 {
            return 0;
        }
        for (i, &sample) in samples[..count].iter().enumerate() {
            self.buf[tail.wrapping_add(i) & self.mask].store(sample, Ordering::Relaxed);
        }
        self.tail.store(tail.wrapping_add(count), Ordering::Release);
        count
    }

    pub(crate) fn pop(&self) -> Option<i16> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let sample = self.buf[head & self.mask].load(Ordering::Relaxed);
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(sample)
    }

    pub(crate) fn pop_slice(&self, dst: &mut [i16]) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let avail = tail.wrapping_sub(head);
        let count = dst.len().min(avail);
        if count == 0 {
            return 0;
        }
        for (i, slot) in dst[..count].iter_mut().enumerate() {
            *slot = self.buf[head.wrapping_add(i) & self.mask].load(Ordering::Relaxed);
        }
        self.head.store(head.wrapping_add(count), Ordering::Release);
        count
    }
}

/// Wideband Opus VOIP encoder accepting 16 kHz mono 20 ms (320-sample) frames.
///
/// Internally runs `mousiki::Encoder` at 48 kHz capped to `Bandwidth::Wideband` (16 kHz audio
/// bandwidth), which produces standard Wideband Opus wire packets while avoiding a SILK
/// resampler initialization mismatch in `mousiki 0.2.1` when `api_sample_rate == 16_000`
/// downshifts on low-frequency/silent speech frames.
pub struct OpusCallEncoder {
    inner: mousiki::Encoder,
    /// Reused 48 kHz scratch frame (20 ms = 960 samples) so encoding never allocates.
    pcm_48k: [i16; OPUS_INTERNAL_FRAME_SAMPLES],
    /// Last 16 kHz sample of the previous frame, so the 3x upsampler interpolates across frame
    /// boundaries instead of holding the final sample (which produced a 50 Hz buzz).
    prev_sample: i16,
}

/// 20 ms at the encoder's internal 48 kHz rate.
const OPUS_INTERNAL_FRAME_SAMPLES: usize = CALL_FRAME_SAMPLES * 3;

impl OpusCallEncoder {
    pub fn new() -> Result<Self, String> {
        let inner = mousiki::Encoder::builder(
            48_000,
            mousiki::Channels::Mono,
            mousiki::Application::Voip,
        )
        .bitrate(mousiki::Bitrate::Bits(CALL_BITRATE_BPS))
        .max_bandwidth(mousiki::Bandwidth::Wideband)
        .complexity(5)
        .inband_fec(true)
        .packet_loss_perc(10)
        .dtx(false)
        .build()
        .map_err(|e| format!("Failed to initialize Opus encoder: {e:?}"))?;
        Ok(Self {
            inner,
            pcm_48k: [0; OPUS_INTERNAL_FRAME_SAMPLES],
            prev_sample: 0,
        })
    }

    /// Encodes a 20 ms 16 kHz mono frame (`320` i16 samples) into a Wideband Opus packet.
    pub fn encode(&mut self, pcm_16k: &[i16], packet: &mut [u8]) -> Result<usize, String> {
        if pcm_16k.len() != CALL_FRAME_SAMPLES {
            return Err(format!(
                "Expected {CALL_FRAME_SAMPLES} samples (20 ms @ 16 kHz), got {}",
                pcm_16k.len()
            ));
        }
        self.prev_sample = upsample_3x_linear_i16(self.prev_sample, pcm_16k, &mut self.pcm_48k);
        self.inner
            .encode(&self.pcm_48k, packet)
            .map_err(|e| format!("Opus encode failed: {e:?}"))
    }
}

/// Upsamples `input` by exactly 3x into `out` (`out.len() == 3 * input.len()`) with linear
/// interpolation continuing from `prev` (the last sample of the previous block). Output lags the
/// input by one 16 kHz sample, which keeps every block boundary continuous. Returns the new `prev`.
fn upsample_3x_linear_i16(prev: i16, input: &[i16], out: &mut [i16]) -> i16 {
    debug_assert_eq!(out.len(), input.len() * 3);
    let mut s0 = prev as i32;
    for (&x, dst) in input.iter().zip(out.chunks_exact_mut(3)) {
        let s1 = x as i32;
        let d = s1 - s0;
        dst[0] = s0 as i16;
        // Rounded thirds; the result lies between s0 and s1 so it always fits in i16.
        dst[1] = (s0 + (d + d.signum()) / 3) as i16;
        dst[2] = (s0 + (2 * d + d.signum()) / 3) as i16;
        s0 = s1;
    }
    s0 as i16
}

/// Creates an Opus VOIP encoder matching Zalỏ's call-audio contract (16 kHz mono, 20 kbps, FEC on).
pub fn create_opus_encoder() -> Result<OpusCallEncoder, String> {
    OpusCallEncoder::new()
}

/// Creates an Opus 16 kHz mono decoder.
pub fn create_opus_decoder() -> Result<mousiki::Decoder, String> {
    mousiki::Decoder::new(CALL_SAMPLE_RATE, mousiki::Channels::Mono)
        .map_err(|e| format!("Failed to initialize Opus decoder: {e:?}"))
}

/// Creates an OpenH264 real-time encoder configured for low-latency 1:1 video calls.
pub fn create_h264_encoder() -> Result<H264Encoder, String> {
    let config = H264EncoderConfig::new()
        .usage_type(UsageType::CameraVideoRealTime)
        .bitrate(BitRate::from_bps(450_000))
        .max_frame_rate(FrameRate::from_hz(24.0))
        .rate_control_mode(RateControlMode::Bitrate)
        .skip_frames(true);
    H264Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
        .map_err(|e| format!("Failed to initialize OpenH264 encoder: {e}"))
}

/// Decodes an H.264 Annex B access unit into `(width, height, rgba8)` if a picture is produced.
pub fn decode_h264_annex_b_to_rgba(
    decoder: &mut H264Decoder,
    annex_b: &[u8],
) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
    if annex_b.is_empty() {
        return Ok(None);
    }

    let mut latest: Option<(u32, u32, Vec<u8>)> = None;
    let mut saw_nal = false;

    for nal in openh264::nal_units(annex_b) {
        saw_nal = true;
        if let Some(yuv) = decoder
            .decode(nal)
            .map_err(|e| format!("OpenH264 decode failed: {e}"))?
        {
            let (w, h) = yuv.dimensions();
            if w > 0 && h > 0 {
                let mut rgba = vec![0u8; w * h * 4];
                yuv.write_rgba8(&mut rgba);
                latest = Some((w as u32, h as u32, rgba));
            }
        }
    }

    if !saw_nal {
        if let Some(yuv) = decoder
            .decode(annex_b)
            .map_err(|e| format!("OpenH264 decode failed: {e}"))?
        {
            let (w, h) = yuv.dimensions();
            if w > 0 && h > 0 {
                let mut rgba = vec![0u8; w * h * 4];
                yuv.write_rgba8(&mut rgba);
                latest = Some((w as u32, h as u32, rgba));
            }
        }
    }

    Ok(latest)
}

/// Encodes an RGBA8 image into an H.264 Annex B access unit, returning `(annex_b_bytes, is_keyframe)`.
pub fn encode_rgba_to_h264_annex_b(
    encoder: &mut H264Encoder,
    width: usize,
    height: usize,
    rgba: &[u8],
    force_keyframe: bool,
) -> Result<(Vec<u8>, bool), String> {
    let expected = width
        .checked_mul(height)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Invalid video frame dimensions".to_string())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err(format!(
            "RGBA buffer size {} does not match {}x{}x4",
            rgba.len(),
            width,
            height
        ));
    }

    if force_keyframe {
        encoder.force_intra_frame();
    }

    let rgb_src = RgbaSliceU8::new(rgba, (width, height));
    let yuv = YUVBuffer::from_rgb_source(rgb_src);
    let bitstream = encoder
        .encode(&yuv)
        .map_err(|e| format!("OpenH264 encode failed: {e}"))?;
    let is_keyframe = matches!(bitstream.frame_type(), FrameType::IDR | FrameType::I);
    Ok((bitstream.to_vec(), is_keyframe))
}

/// Downmixes interleaved multi-channel f32 samples (`[-1.0, 1.0]`) to mono and linearly
/// resamples from `src_rate` to `dst_rate`, returning signed 16-bit PCM.
pub fn resample_interleaved_f32_to_mono_i16(
    interleaved: &[f32],
    channels: usize,
    src_rate: u32,
    dst_rate: u32,
) -> Vec<i16> {
    if interleaved.is_empty() || channels == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }

    let frame_count = interleaved.len() / channels;
    if frame_count == 0 {
        return Vec::new();
    }

    let mut mono = Vec::with_capacity(frame_count);
    let inv_ch = 1.0f32 / channels as f32;
    for chunk in interleaved.chunks_exact(channels) {
        let sum: f32 = chunk.iter().copied().sum();
        mono.push((sum * inv_ch).clamp(-1.0, 1.0));
    }

    let resampled = resample_linear_f32(&mono, src_rate, dst_rate);
    resampled
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)
        .collect()
}

/// Linearly resamples mono `f32` audio from `src_rate` Hz to `dst_rate` Hz.
pub fn resample_linear_f32(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return input.to_vec();
    }

    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((input.len() as f64) * (dst_rate as f64) / (src_rate as f64)).round() as usize;
    if out_len == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(out_len);
    let last_idx = input.len() - 1;
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(last_idx);
        let frac = (pos - idx as f64) as f32;
        let s0 = input[idx];
        let s1 = input[(idx + 1).min(last_idx)];
        out.push(s0 + (s1 - s0) * frac);
    }
    out
}

/// Linearly resamples mono `i16` audio from `src_rate` Hz to `dst_rate` Hz.
pub fn resample_linear_i16(input: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate {
        return input.to_vec();
    }

    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((input.len() as f64) * (dst_rate as f64) / (src_rate as f64)).round() as usize;
    if out_len == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(out_len);
    let last_idx = input.len() - 1;
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(last_idx);
        let frac = pos - idx as f64;
        let s0 = input[idx] as f64;
        let s1 = input[(idx + 1).min(last_idx)] as f64;
        let v = (s0 + (s1 - s0) * frac)
            .round()
            .clamp(i16::MIN as f64, i16::MAX as f64);
        out.push(v as i16);
    }
    out
}

/// Builds a standard 44-byte RIFF/WAVE PCM header.
pub fn build_wav_header(
    data_bytes: u32,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
) -> [u8; 44] {
    let byte_rate = sample_rate * (channels as u32) * (bits_per_sample as u32 / 8);
    let block_align = channels * (bits_per_sample / 8);
    let riff_size = 36u32.saturating_add(data_bytes);

    let mut hdr = [0u8; 44];
    hdr[0..4].copy_from_slice(b"RIFF");
    hdr[4..8].copy_from_slice(&riff_size.to_le_bytes());
    hdr[8..12].copy_from_slice(b"WAVE");
    hdr[12..16].copy_from_slice(b"fmt ");
    hdr[16..20].copy_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    hdr[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM format = 1
    hdr[22..24].copy_from_slice(&channels.to_le_bytes());
    hdr[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    hdr[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    hdr[32..34].copy_from_slice(&block_align.to_le_bytes());
    hdr[34..36].copy_from_slice(&bits_per_sample.to_le_bytes());
    hdr[36..40].copy_from_slice(b"data");
    hdr[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    hdr
}

/// The tone that tells the other side they are being recorded: a short, quiet beep in our outgoing
/// audio when the recording starts and every 15 seconds after, like the Android app's. It counts
/// samples, so it keeps time with the audio.
struct BeepTone {
    position: usize,
}

impl BeepTone {
    const PERIOD: usize = CALL_SAMPLE_RATE as usize * 15;
    const LENGTH: usize = CALL_SAMPLE_RATE as usize / 4;
    /// Faded in and out over 10 ms, so it doesn't click.
    const FADE: usize = CALL_SAMPLE_RATE as usize / 100;
    const FREQUENCY_HZ: f32 = 1000.0;
    const PEAK: f32 = 0.08 * i16::MAX as f32;

    fn new() -> Self {
        Self { position: 0 }
    }

    /// Adds what is due of the beep to the next stretch of audio.
    fn mix_into(&mut self, frame: &mut [i16]) {
        for sample in frame {
            let at = self.position;
            self.position = (self.position + 1) % Self::PERIOD;
            if at >= Self::LENGTH {
                continue;
            }
            let edge = at.min(Self::LENGTH - 1 - at);
            let gain = (edge as f32 / Self::FADE as f32).min(1.0);
            let phase = std::f32::consts::TAU * Self::FREQUENCY_HZ * at as f32 / CALL_SAMPLE_RATE as f32;
            *sample = sample.saturating_add((Self::PEAK * gain * phase.sin()) as i16);
        }
    }
}

struct ActiveRecording {
    path: PathBuf,
    file: File,
    data_bytes: u32,
    sample_rate: u32,
}

/// Local RIFF/WAVE PCM recorder for call recordings and voice messages.
pub struct CallRecorder {
    recordings_dir: PathBuf,
    sample_rate: u32,
    active: Mutex<Option<ActiveRecording>>,
}

impl CallRecorder {
    pub fn new(recordings_dir: PathBuf) -> Self {
        Self::with_sample_rate(recordings_dir, CALL_SAMPLE_RATE)
    }

    pub fn with_sample_rate(recordings_dir: PathBuf, sample_rate: u32) -> Self {
        Self {
            recordings_dir,
            sample_rate,
            active: Mutex::new(None),
        }
    }

    /// Starts a new WAV call recording under `recordings_dir` and returns the created file path.
    pub fn start(&self, call_id: &str, peer_name: &str) -> Result<String, String> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let safe_peer = sanitize_filename(peer_name);
        let safe_call = sanitize_filename(call_id);
        let filename = format!("call-{ts}-{safe_peer}-{safe_call}.wav");
        let path = self.recordings_dir.join(filename);
        self.start_at_path(path)
            .map(|p| p.to_string_lossy().to_string())
    }

    /// Starts a new WAV recording at a specific destination path.
    pub fn start_at_path(&self, path: PathBuf) -> Result<PathBuf, String> {
        let _ = self.stop()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create recordings directory {}: {e}",
                    parent.display()
                )
            })?;
        }

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("Failed to create recording {}: {e}", path.display()))?;

        let header = build_wav_header(0, self.sample_rate, CALL_CHANNELS, WAV_BITS_PER_SAMPLE);
        file.write_all(&header)
            .map_err(|e| format!("Failed to write WAV header: {e}"))?;

        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Call recorder lock poisoned".to_string())?;
        *guard = Some(ActiveRecording {
            path: path.clone(),
            file,
            data_bytes: 0,
            sample_rate: self.sample_rate,
        });

        Ok(path)
    }

    /// Appends signed 16-bit PCM samples to the active recording, if any.
    pub fn push_pcm_i16(&self, samples: &[i16]) -> Result<(), String> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Call recorder lock poisoned".to_string())?;
        let Some(rec) = guard.as_mut() else {
            return Ok(());
        };
        let mut buf = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        rec.file
            .write_all(&buf)
            .map_err(|e| format!("Failed to write PCM samples: {e}"))?;
        rec.data_bytes = rec.data_bytes.saturating_add(buf.len() as u32);
        Ok(())
    }

    /// Finalizes the WAV header and closes the active recording, returning its path. `None` when
    /// nothing was being recorded, or not a single sample came in: that file is removed.
    pub fn stop(&self) -> Result<Option<PathBuf>, String> {
        let active = self
            .active
            .lock()
            .map_err(|_| "Call recorder lock poisoned".to_string())?
            .take();
        let Some(mut rec) = active else {
            return Ok(None);
        };
        if rec.data_bytes == 0 {
            drop(rec.file);
            let _ = fs::remove_file(&rec.path);
            return Ok(None);
        }

        let header = build_wav_header(
            rec.data_bytes,
            rec.sample_rate,
            CALL_CHANNELS,
            WAV_BITS_PER_SAMPLE,
        );
        rec.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("Failed to seek WAV header: {e}"))?;
        rec.file
            .write_all(&header)
            .map_err(|e| format!("Failed to finalize WAV header: {e}"))?;
        rec.file
            .flush()
            .map_err(|e| format!("Failed to flush WAV recording: {e}"))?;

        Ok(Some(rec.path))
    }
}

/// Internal call media transport abstraction bridging either an in-process `EmbeddedAudio`
/// handle or a WebSocket `/ws/call-audio` stream (used in 2-process daemon mode).
pub(crate) enum CallAudioChannel {
    Embedded(Arc<EmbeddedAudio>),
    WebSocket(WsAudioChannel),
}

impl CallAudioChannel {
    pub(crate) fn send_owned(&self, frame: Vec<u8>) {
        match self {
            Self::Embedded(audio) => audio.send_owned(frame),
            Self::WebSocket(ws) => ws.send_owned(frame),
        }
    }

    pub(crate) async fn next(&self, timeout: Duration) -> AudioPoll {
        match self {
            Self::Embedded(audio) => audio.next(timeout).await,
            Self::WebSocket(ws) => ws.next(timeout).await,
        }
    }

    pub(crate) fn close(&self) {
        match self {
            Self::Embedded(audio) => audio.close(),
            Self::WebSocket(ws) => ws.close(),
        }
    }
}

/// Binary WebSocket transport for `/ws/call-audio` matching `EmbeddedAudio`'s frame protocol.
pub(crate) struct WsAudioChannel {
    stop: Arc<AtomicBool>,
    stop_tx: watch::Sender<bool>,
    out_tx: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    in_rx: TokioMutex<mpsc::UnboundedReceiver<Vec<u8>>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl WsAudioChannel {
    /// Validates `ws_url` and optional bearer token synchronously, then spawns a Tokio task
    /// that establishes the WebSocket connection and forwards binary call media frames.
    ///
    /// Early outgoing frames (e.g., initial `0x06` PLI) sent before the handshake finishes
    /// are buffered in an unbounded `mpsc` channel and flushed immediately on connect.
    pub(crate) fn connect(ws_url: String, bearer_token: Option<String>) -> Result<Self, String> {
        let mut req = ws_url
            .as_str()
            .into_client_request()
            .map_err(|e| format!("Invalid call media WebSocket URL '{ws_url}': {e}"))?;
        if !matches!(req.uri().scheme_str(), Some("ws" | "wss")) {
            return Err(format!(
                "Call media WebSocket URL must use ws:// or wss:// scheme: '{ws_url}'"
            ));
        }

        if let Some(token) = bearer_token {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                let header_val = HeaderValue::from_str(&format!("Bearer {trimmed}"))
                    .map_err(|e| format!("Invalid call media bearer token header: {e}"))?;
                req.headers_mut().insert("Authorization", header_val);
            }
        }

        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (in_tx, in_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (stop_tx, mut stop_rx) = watch::channel(false);
        let stop = Arc::new(AtomicBool::new(false));
        let task_stop = Arc::clone(&stop);
        let ws_url_for_log = ws_url;

        let task = tokio::spawn(async move {
            let connect_res = tokio::select! {
                biased;
                _ = stop_rx.changed() => return,
                res = tokio_tungstenite::connect_async(req) => res,
            };

            let mut ws_stream = match connect_res {
                Ok((stream, _)) => stream,
                Err(err) => {
                    tracing::warn!("Call media WebSocket connect failed ({ws_url_for_log}): {err}");
                    return;
                }
            };

            loop {
                if *stop_rx.borrow() || task_stop.load(Ordering::Acquire) {
                    let _ = tokio::time::timeout(
                        Duration::from_millis(250),
                        ws_stream.send(WsMessage::Close(None)),
                    )
                    .await;
                    break;
                }

                tokio::select! {
                    _ = stop_rx.changed() => {
                        let _ = tokio::time::timeout(
                            Duration::from_millis(250),
                            ws_stream.send(WsMessage::Close(None)),
                        )
                        .await;
                        break;
                    }
                    outgoing = out_rx.recv() => {
                        match outgoing {
                            Some(frame) => {
                                let send_res = tokio::select! {
                                    biased;
                                    _ = stop_rx.changed() => break,
                                    res = ws_stream.send(WsMessage::Binary(frame.into())) => res,
                                };
                                if send_res.is_err() {
                                    break;
                                }
                            }
                            None => {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(250),
                                    ws_stream.send(WsMessage::Close(None)),
                                )
                                .await;
                                break;
                            }
                        }
                    }
                    incoming = ws_stream.next() => {
                        match incoming {
                            Some(Ok(WsMessage::Binary(data))) => {
                                if in_tx.send(data.to_vec()).is_err() {
                                    break;
                                }
                            }
                            Some(Ok(WsMessage::Ping(payload))) => {
                                let pong_res = tokio::select! {
                                    biased;
                                    _ = stop_rx.changed() => break,
                                    res = ws_stream.send(WsMessage::Pong(payload)) => res,
                                };
                                if pong_res.is_err() {
                                    break;
                                }
                            }
                            Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
        });

        Ok(Self {
            stop,
            stop_tx,
            out_tx: Mutex::new(Some(out_tx)),
            in_rx: TokioMutex::new(in_rx),
            task: Mutex::new(Some(task)),
        })
    }

    pub(crate) fn send_owned(&self, frame: Vec<u8>) {
        if self.stop.load(Ordering::Acquire) {
            return;
        }
        if let Ok(guard) = self.out_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(frame);
            }
        }
    }

    pub(crate) async fn next(&self, timeout: Duration) -> AudioPoll {
        if self.stop.load(Ordering::Acquire) {
            return AudioPoll::Closed;
        }
        let mut rx = self.in_rx.lock().await;
        match rx.try_recv() {
            Ok(frame) => return AudioPoll::Frame(frame),
            Err(mpsc::error::TryRecvError::Disconnected) => return AudioPoll::Closed,
            Err(mpsc::error::TryRecvError::Empty) => {}
        }
        if self.stop.load(Ordering::Acquire) {
            return AudioPoll::Closed;
        }
        let mut stop_rx = self.stop_tx.subscribe();
        if *stop_rx.borrow() {
            return AudioPoll::Closed;
        }
        tokio::select! {
            biased;
            _ = stop_rx.changed() => AudioPoll::Closed,
            res = tokio::time::timeout(timeout, rx.recv()) => match res {
                Ok(Some(frame)) => AudioPoll::Frame(frame),
                Ok(None) => AudioPoll::Closed,
                Err(_) => AudioPoll::Timeout,
            }
        }
    }

    pub(crate) fn close(&self) {
        self.stop.store(true, Ordering::Release);
        self.stop_tx.send_replace(true);
        if let Ok(mut guard) = self.out_tx.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.task.lock() {
            // Drop handle without aborting so the background task can flush a clean WS Close frame.
            let _ = guard.take();
        }
    }
}

impl Drop for WsAudioChannel {
    fn drop(&mut self) {
        self.close();
    }
}

struct ActiveCallSession {
    stop: Arc<AtomicBool>,
    audio: Arc<CallAudioChannel>,
    reader_task: JoinHandle<()>,
    playback_task: JoinHandle<()>,
    capture_task: JoinHandle<()>,
    video_decode_thread: Option<std::thread::JoinHandle<()>>,
    audio_thread: Option<std::thread::JoinHandle<()>>,
    camera_thread: Option<std::thread::JoinHandle<()>>,
    recorder: Option<Arc<CallRecorder>>,
    video_encoder: Mutex<Option<H264Encoder>>,
}

struct ActiveVoiceRecording {
    stop: Arc<AtomicBool>,
    recorder: Arc<CallRecorder>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Native 1:1 voice & video call engine + chat voice message recorder.
pub struct NativeCallEngine {
    recordings_dir: PathBuf,
    active: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    camera_on: Arc<AtomicBool>,
    /// Whether the other side hears a beep now and then while a call is recorded.
    record_beep: Arc<AtomicBool>,
    pli_requested: Arc<AtomicBool>,
    preferred_input_device: Mutex<Option<String>>,
    preferred_output_device: Mutex<Option<String>>,
    latest_video: Arc<Mutex<Option<CallVideoFrame>>>,
    video_notify_pending: Arc<AtomicBool>,
    video_seq: Arc<AtomicU64>,
    session: Mutex<Option<ActiveCallSession>>,
    voice_recording: Mutex<Option<ActiveVoiceRecording>>,
}

impl NativeCallEngine {
    pub fn new(recordings_dir: PathBuf) -> Self {
        Self {
            recordings_dir,
            active: Arc::new(AtomicBool::new(false)),
            muted: Arc::new(AtomicBool::new(false)),
            camera_on: Arc::new(AtomicBool::new(false)),
            record_beep: Arc::new(AtomicBool::new(true)),
            pli_requested: Arc::new(AtomicBool::new(false)),
            preferred_input_device: Mutex::new(None),
            preferred_output_device: Mutex::new(None),
            latest_video: Arc::new(Mutex::new(None)),
            video_notify_pending: Arc::new(AtomicBool::new(false)),
            video_seq: Arc::new(AtomicU64::new(0)),
            session: Mutex::new(None),
            voice_recording: Mutex::new(None),
        }
    }

    /// Returns the latest decoded remote video frame and clears the coalesced notification flag.
    pub fn take_latest_video_frame(&self) -> Option<CallVideoFrame> {
        let guard = self.latest_video.lock().ok()?;
        self.video_notify_pending.store(false, Ordering::Release);
        guard.clone()
    }

    pub fn set_preferred_input_device(&self, name: Option<String>) {
        if let Ok(mut g) = self.preferred_input_device.lock() {
            *g = name.filter(|s| !s.trim().is_empty());
        }
    }

    pub fn set_preferred_output_device(&self, name: Option<String>) {
        if let Ok(mut g) = self.preferred_output_device.lock() {
            *g = name.filter(|s| !s.trim().is_empty());
        }
    }

    /// Starts full-duplex call audio (and optional video decoding / recording) against `EmbeddedCore`.
    ///
    /// Starting over, for another microphone or speaker, leaves the camera the way it is: `video`
    /// says what kind of call it is, only [`Self::set_camera_on`] says whether we are seen in it.
    pub fn start_call_media(
        &self,
        core: &Arc<EmbeddedCore>,
        video: bool,
        record_peer: Option<(&str, &str)>,
        event_tx: broadcast::Sender<BackendEvent>,
    ) -> Result<(), String> {
        let camera_on = self.is_camera_on();
        self.stop_call_media();
        self.set_camera_on(camera_on);

        let audio = core
            .open_audio()
            .map_err(|(code, reason)| format!("Call audio unavailable ({code}): {reason}"))?;
        let audio = Arc::new(CallAudioChannel::Embedded(Arc::new(audio)));
        self.start_call_media_with_channel(audio, video, record_peer, event_tx)
    }

    /// Starts full-duplex call audio (and optional video decoding / recording) over a WebSocket
    /// `/ws/call-audio` transport (for 2-process daemon or remote server mode).
    pub fn start_call_media_ws(
        &self,
        ws_url: String,
        bearer_token: Option<String>,
        video: bool,
        record_peer: Option<(&str, &str)>,
        event_tx: broadcast::Sender<BackendEvent>,
    ) -> Result<(), String> {
        let camera_on = self.is_camera_on();
        self.stop_call_media();
        self.set_camera_on(camera_on);

        let channel = WsAudioChannel::connect(ws_url, bearer_token)?;
        let audio = Arc::new(CallAudioChannel::WebSocket(channel));
        self.start_call_media_with_channel(audio, video, record_peer, event_tx)
    }

    fn start_call_media_with_channel(
        &self,
        audio: Arc<CallAudioChannel>,
        video: bool,
        record_peer: Option<(&str, &str)>,
        event_tx: broadcast::Sender<BackendEvent>,
    ) -> Result<(), String> {
        let recorder = if let Some((call_id, peer_name)) = record_peer {
            let rec = Arc::new(CallRecorder::new(self.recordings_dir.clone()));
            if let Err(err) = rec.start(call_id, peer_name) {
                tracing::warn!("Failed to start call WAV recording: {err}");
                None
            } else {
                Some(rec)
            }
        } else {
            None
        };

        let stop = Arc::new(AtomicBool::new(false));
        let seen_remote_audio = Arc::new(AtomicBool::new(false));
        let jitter = Arc::new(Mutex::new(JitterBuffer::new(3, 25)));
        let speaker_ring = Arc::new(PcmRingBuffer::new(16_384));
        let mic_ring = Arc::new(PcmRingBuffer::new(16_384));
        let mic_mix_pcm = Arc::new(Mutex::new(VecDeque::<i16>::with_capacity(
            CALL_FRAME_SAMPLES * 8,
        )));

        if let Ok(mut slot) = self.latest_video.lock() {
            *slot = None;
        }
        self.video_notify_pending.store(false, Ordering::Release);
        self.active.store(true, Ordering::Release);
        self.pli_requested.store(false, Ordering::Release);

        // If joining a video call, proactively request an initial keyframe from peer.
        if video {
            audio.send_owned(vec![0x06]);
        }

        // Bounded sync channel offloading H.264 Annex B decoding onto a dedicated OS thread.
        let (video_tx, video_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(8);

        let video_decode_thread = {
            let stop = Arc::clone(&stop);
            let audio = Arc::clone(&audio);
            let latest_video = Arc::clone(&self.latest_video);
            let video_notify_pending = Arc::clone(&self.video_notify_pending);
            let video_seq = Arc::clone(&self.video_seq);
            let event_tx = event_tx.clone();

            std::thread::Builder::new()
                .name("zalo-call-h264-dec".to_string())
                .spawn(move || {
                    let mut h264_decoder: Option<H264Decoder> = None;
                    let mut last_pli_sent = Instant::now() - Duration::from_secs(5);

                    loop {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let annex_b = match video_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(buf) => buf,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        };
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if h264_decoder.is_none() {
                            match H264Decoder::new() {
                                Ok(dec) => h264_decoder = Some(dec),
                                Err(err) => {
                                    tracing::warn!(
                                        "Failed to initialize OpenH264 decoder: {err}"
                                    );
                                }
                            }
                        }
                        if let Some(dec) = h264_decoder.as_mut() {
                            match decode_h264_annex_b_to_rgba(dec, &annex_b) {
                                Ok(Some((width, height, rgba))) => {
                                    let seq = video_seq.fetch_add(1, Ordering::Relaxed) + 1;
                                    let frame = CallVideoFrame {
                                        seq,
                                        width,
                                        height,
                                        rgba: Arc::from(rgba),
                                    };
                                    if let Ok(mut slot) = latest_video.lock() {
                                        *slot = Some(frame);
                                    }
                                    if video_notify_pending
                                        .compare_exchange(
                                            false,
                                            true,
                                            Ordering::AcqRel,
                                            Ordering::Acquire,
                                        )
                                        .is_ok()
                                    {
                                        let _ = event_tx.send(BackendEvent::CallVideoFrameReady);
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    tracing::debug!("H.264 decode error: {err}");
                                    if last_pli_sent.elapsed() >= Duration::from_secs(1) {
                                        audio.send_owned(vec![0x06]);
                                        last_pli_sent = Instant::now();
                                    }
                                }
                            }
                        }
                    }
                })
                .ok()
        };

        // 1) Async reader task consuming `0x01` (Opus), `0x03` (H.264 Annex B), `0x05` (PLI).
        let reader_task = {
            let audio = Arc::clone(&audio);
            let stop = Arc::clone(&stop);
            let active = Arc::clone(&self.active);
            let jitter = Arc::clone(&jitter);
            let seen_remote_audio = Arc::clone(&seen_remote_audio);
            let pli_requested = Arc::clone(&self.pli_requested);

            tokio::spawn(async move {
                let mut last_pli_sent = Instant::now() - Duration::from_secs(5);

                while !stop.load(Ordering::Acquire) {
                    match audio.next(Duration::from_millis(250)).await {
                        AudioPoll::Frame(frame) => {
                            if frame.is_empty() {
                                continue;
                            }
                            match frame[0] {
                                0x01 if frame.len() >= 7 => {
                                    let seq = u16::from_be_bytes([frame[1], frame[2]]);
                                    let opus = frame[7..].to_vec();
                                    if let Ok(mut jb) = jitter.lock() {
                                        jb.push(seq, opus);
                                    }
                                    seen_remote_audio.store(true, Ordering::Release);
                                }
                                0x03 if frame.len() >= 6 => {
                                    if let Err(std::sync::mpsc::TrySendError::Full(_)) =
                                        video_tx.try_send(frame[6..].to_vec())
                                    {
                                        if last_pli_sent.elapsed() >= Duration::from_secs(1) {
                                            audio.send_owned(vec![0x06]);
                                            last_pli_sent = Instant::now();
                                        }
                                    }
                                }
                                0x05 => {
                                    pli_requested.store(true, Ordering::Release);
                                }
                                _ => {}
                            }
                        }
                        AudioPoll::Timeout => continue,
                        AudioPoll::Closed => {
                            stop.store(true, Ordering::Release);
                            active.store(false, Ordering::Release);
                            break;
                        }
                    }
                }
            })
        };

        // 2) 20 ms Opus decode pacer popping from JitterBuffer → lock-free speaker ring (+ optional WAV mix).
        let playback_task = {
            let stop = Arc::clone(&stop);
            let jitter = Arc::clone(&jitter);
            let seen_remote_audio = Arc::clone(&seen_remote_audio);
            let speaker_ring = Arc::clone(&speaker_ring);
            let mic_mix_pcm = Arc::clone(&mic_mix_pcm);
            let recorder = recorder.clone();

            tokio::spawn(async move {
                let mut decoder = match create_opus_decoder() {
                    Ok(dec) => dec,
                    Err(err) => {
                        tracing::error!("{err}");
                        return;
                    }
                };

                let mut interval = tokio::time::interval(Duration::from_millis(20));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut pcm = [0i16; CALL_FRAME_SAMPLES];

                while !stop.load(Ordering::Acquire) {
                    interval.tick().await;
                    if !seen_remote_audio.load(Ordering::Acquire) {
                        continue;
                    }

                    let (playing, packet) = match jitter.lock() {
                        Ok(mut jb) => (jb.is_playing(), jb.pop()),
                        Err(_) => break,
                    };
                    let decoded_samples = match packet {
                        Some(pkt) => match decoder.decode(&pkt, &mut pcm, false) {
                            Ok(n) => n,
                            Err(_) => decoder.conceal(&mut pcm).unwrap_or(0),
                        },
                        None if playing => decoder.conceal(&mut pcm).unwrap_or(0),
                        None => {
                            pcm.fill(0);
                            pcm.len()
                        }
                    };

                    if decoded_samples == 0 {
                        continue;
                    }
                    let slice = &pcm[..decoded_samples.min(CALL_FRAME_SAMPLES)];

                    speaker_ring.push_slice(slice);

                    if let Some(rec) = &recorder {
                        let mut mixed = Vec::with_capacity(slice.len());
                        if let Ok(mut mic_q) = mic_mix_pcm.lock() {
                            for &remote_s in slice {
                                let local_s = mic_q.pop_front().unwrap_or(0);
                                let sum = (remote_s as i32 + local_s as i32)
                                    .clamp(i16::MIN as i32, i16::MAX as i32)
                                    as i16;
                                mixed.push(sum);
                            }
                        } else {
                            mixed.extend_from_slice(slice);
                        }
                        let _ = rec.push_pcm_i16(&mixed);
                    }
                }
            })
        };

        // 2b) 10 ms capture pacer draining lock-free mic_ring → OpusCallEncoder → `0x02` wire frames.
        let capture_task = {
            let stop = Arc::clone(&stop);
            let muted = Arc::clone(&self.muted);
            let audio = Arc::clone(&audio);
            let mic_ring = Arc::clone(&mic_ring);
            let mic_mix_pcm = Arc::clone(&mic_mix_pcm);
            let has_recorder = recorder.is_some();
            let record_beep = Arc::clone(&self.record_beep);

            tokio::spawn(async move {
                let mut encoder = match create_opus_encoder() {
                    Ok(enc) => enc,
                    Err(err) => {
                        tracing::error!("{err}");
                        return;
                    }
                };

                let mut interval = tokio::time::interval(Duration::from_millis(10));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut frame = [0i16; CALL_FRAME_SAMPLES];
                let mut fill = 0usize;
                let mut packet_buf = vec![0u8; 1275];
                let mut beep = BeepTone::new();

                while !stop.load(Ordering::Acquire) {
                    interval.tick().await;
                    if stop.load(Ordering::Acquire) {
                        break;
                    }

                    loop {
                        let n = mic_ring.pop_slice(&mut frame[fill..]);
                        if n == 0 {
                            break;
                        }
                        fill += n;
                        if fill < CALL_FRAME_SAMPLES {
                            break;
                        }
                        fill = 0;

                        if muted.load(Ordering::Acquire) {
                            frame.fill(0);
                        }
                        if has_recorder && record_beep.load(Ordering::Acquire) {
                            beep.mix_into(&mut frame);
                        }

                        if has_recorder {
                            if let Ok(mut q) = mic_mix_pcm.lock() {
                                for &s in &frame {
                                    q.push_back(s);
                                }
                                while q.len() > MAX_MIC_MIX_SAMPLES {
                                    q.pop_front();
                                }
                            }
                        }

                        match encoder.encode(&frame, &mut packet_buf) {
                            Ok(encoded_len) => {
                                let mut wire = Vec::with_capacity(1 + encoded_len);
                                wire.push(0x02);
                                wire.extend_from_slice(&packet_buf[..encoded_len]);
                                audio.send_owned(wire);
                            }
                            Err(err) => {
                                tracing::warn!("Opus call audio encode failed: {err}");
                            }
                        }
                    }
                }
            })
        };

        // 3) Dedicated OS thread owning cpal input & output streams (gracefully degrades if headless).
        //    Tests leave the microphone, the speakers and the camera of the PC they run on alone.
        let preferred_in = self.preferred_input_device.lock().ok().and_then(|g| g.clone());
        let preferred_out = self.preferred_output_device.lock().ok().and_then(|g| g.clone());
        let audio_thread = if cfg!(test) {
            None
        } else {
            let stop = Arc::clone(&stop);
            let speaker_ring = Arc::clone(&speaker_ring);
            let mic_ring = Arc::clone(&mic_ring);

            std::thread::Builder::new()
                .name("zalo-call-audio".to_string())
                .spawn(move || {
                    run_call_cpal_thread(
                        stop,
                        speaker_ring,
                        mic_ring,
                        preferred_in,
                        preferred_out,
                    );
                })
                .ok()
        };

        // 4) Dedicated OS thread capturing webcam frames whenever `camera_on` is true, encoding
        //    H.264 Annex B (with initial + PLI + periodic keyframes), and sending `0x04` packets.
        let camera_thread = if cfg!(test) {
            None
        } else {
            let stop = Arc::clone(&stop);
            let camera_on = Arc::clone(&self.camera_on);
            let pli_requested = Arc::clone(&self.pli_requested);
            let audio = Arc::clone(&audio);

            std::thread::Builder::new()
                .name("zalo-call-camera".to_string())
                .spawn(move || {
                    run_call_camera_thread(stop, camera_on, pli_requested, audio, event_tx);
                })
                .ok()
        };

        let session = ActiveCallSession {
            stop,
            audio,
            reader_task,
            playback_task,
            capture_task,
            video_decode_thread,
            audio_thread,
            camera_thread,
            recorder,
            video_encoder: Mutex::new(None),
        };

        if let Ok(mut guard) = self.session.lock() {
            *guard = Some(session);
        }

        Ok(())
    }

    /// Encodes an RGBA8 frame as H.264 Annex B and transmits it as a `0x04` call video packet
    /// when a call is active and the local camera is enabled.
    pub fn send_video_frame_rgba(
        &self,
        width: usize,
        height: usize,
        rgba: &[u8],
    ) -> Result<(), String> {
        if !self.is_active() || !self.camera_on.load(Ordering::Acquire) {
            return Ok(());
        }
        let guard = self
            .session
            .lock()
            .map_err(|_| "Call session lock poisoned".to_string())?;
        let Some(sess) = guard.as_ref() else {
            return Ok(());
        };

        let force_idr = self.pli_requested.swap(false, Ordering::AcqRel);
        let mut enc_guard = sess
            .video_encoder
            .lock()
            .map_err(|_| "Video encoder lock poisoned".to_string())?;
        if enc_guard.is_none() {
            *enc_guard = Some(create_h264_encoder()?);
        }
        let enc = enc_guard.as_mut().unwrap();
        let (annex_b, is_key) = encode_rgba_to_h264_annex_b(enc, width, height, rgba, force_idr)?;
        if annex_b.is_empty() {
            return Ok(());
        }

        let mut packet = Vec::with_capacity(2 + annex_b.len());
        packet.push(0x04);
        packet.push(u8::from(is_key));
        packet.extend_from_slice(&annex_b);
        sess.audio.send_owned(packet);
        Ok(())
    }

    /// Cleanly stops active call media, audio devices, decoder/encoder tasks, and finalizes WAV recording.
    pub fn stop_call_media(&self) {
        self.active.store(false, Ordering::Release);
        self.camera_on.store(false, Ordering::Release);
        self.pli_requested.store(false, Ordering::Release);

        let prev = self.session.lock().ok().and_then(|mut g| g.take());
        if let Some(mut sess) = prev {
            sess.stop.store(true, Ordering::Release);
            sess.audio.close();
            sess.reader_task.abort();
            sess.playback_task.abort();
            sess.capture_task.abort();
            if let Some(handle) = sess.video_decode_thread.take() {
                let _ = handle.join();
            }
            if let Some(handle) = sess.audio_thread.take() {
                let _ = handle.join();
            }
            if let Some(handle) = sess.camera_thread.take() {
                let _ = handle.join();
            }
            if let Some(rec) = sess.recorder {
                let _ = rec.stop();
            }
        }

        if let Ok(mut slot) = self.latest_video.lock() {
            *slot = None;
        }
        self.video_notify_pending.store(false, Ordering::Release);
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    /// Whether our camera is sent, now or (before the call connects) from the start.
    pub fn set_camera_on(&self, on: bool) {
        self.camera_on.store(on, Ordering::Release);
    }

    /// Whether the other side hears a beep now and then while a call is recorded.
    pub fn set_record_beep(&self, on: bool) {
        self.record_beep.store(on, Ordering::Release);
    }

    pub fn is_camera_on(&self) -> bool {
        self.camera_on.load(Ordering::Acquire)
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn list_input_devices(&self) -> Vec<String> {
        let host = cpal::default_host();
        host.input_devices()
            .map(|devs| devs.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default()
    }

    pub fn list_output_devices(&self) -> Vec<String> {
        let host = cpal::default_host();
        host.output_devices()
            .map(|devs| devs.filter_map(|d| d.name().ok()).collect())
            .unwrap_or_default()
    }

    /// Starts recording a chat voice message from the default microphone into a temp WAV file.
    pub fn start_voice_recording(&self) -> Result<(), String> {
        let _ = self.stop_voice_recording();

        let host = cpal::default_host();
        let preferred_in = self.preferred_input_device.lock().ok().and_then(|g| g.clone());
        if find_input_candidates(&host, preferred_in.as_deref()).is_empty() {
            return Err("No microphone input device available".to_string());
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let path = self.recordings_dir.join(format!("voice-{ts}.wav"));
        let recorder = Arc::new(CallRecorder::with_sample_rate(
            self.recordings_dir.clone(),
            CALL_SAMPLE_RATE,
        ));
        recorder.start_at_path(path)?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = Arc::clone(&stop);
        let rec_for_thread = Arc::clone(&recorder);

        let thread = std::thread::Builder::new()
            .name("zalo-voice-record".to_string())
            .spawn(move || {
                run_voice_record_cpal_thread(stop_for_thread, rec_for_thread, preferred_in);
            })
            .map_err(|e| format!("Failed to spawn voice recorder thread: {e}"))?;

        let mut guard = self
            .voice_recording
            .lock()
            .map_err(|_| "Voice recording lock poisoned".to_string())?;
        *guard = Some(ActiveVoiceRecording {
            stop,
            recorder,
            thread: Some(thread),
        });
        Ok(())
    }

    /// Stops an active chat voice message recording, finalizes its WAV header, and returns its path.
    pub fn stop_voice_recording(&self) -> Result<Option<PathBuf>, String> {
        let prev = self
            .voice_recording
            .lock()
            .map_err(|_| "Voice recording lock poisoned".to_string())?
            .take();
        let Some(mut rec) = prev else {
            return Ok(None);
        };
        rec.stop.store(true, Ordering::Release);
        if let Some(handle) = rec.thread.take() {
            let _ = handle.join();
        }
        rec.recorder.stop()
    }
}

impl Drop for NativeCallEngine {
    fn drop(&mut self) {
        self.stop_call_media();
        let _ = self.stop_voice_recording();
    }
}

/// How often in a row the camera may fail before the call goes on without it. More than once: right
/// after a restart it can still be busy.
const CAMERA_ATTEMPTS: u32 = 3;
const CAMERA_RETRY_DELAY: Duration = Duration::from_secs(1);

/// Runs `capture` whenever the camera is on, until `stop`. `capture` returns when the camera is
/// turned off, or with the reason it doesn't work; it sets its argument once pictures arrive. When it
/// keeps failing the camera is turned off, and `on_failure` gets the reason.
fn run_while_camera_on(
    stop: &AtomicBool,
    camera_on: &AtomicBool,
    retry_delay: Duration,
    mut capture: impl FnMut(&mut bool) -> Result<(), String>,
    on_failure: impl Fn(String),
) {
    let mut failures = 0;
    while !stop.load(Ordering::Acquire) {
        if !camera_on.load(Ordering::Acquire) {
            failures = 0;
            std::thread::sleep(Duration::from_millis(80));
            continue;
        }
        let mut worked = false;
        let Err(err) = capture(&mut worked) else {
            failures = 0;
            continue;
        };
        tracing::warn!("Call camera capture unavailable: {err}");
        failures = if worked { 1 } else { failures + 1 };
        if failures >= CAMERA_ATTEMPTS {
            failures = 0;
            // Unless it was turned off meanwhile, which is what counts then.
            if camera_on.swap(false, Ordering::AcqRel) {
                on_failure(err);
            }
            continue;
        }
        let retry_at = Instant::now() + retry_delay;
        while Instant::now() < retry_at
            && !stop.load(Ordering::Acquire)
            && camera_on.load(Ordering::Acquire)
        {
            std::thread::sleep(retry_delay.min(Duration::from_millis(80)));
        }
    }
}

fn run_call_camera_thread(
    stop: Arc<AtomicBool>,
    camera_on: Arc<AtomicBool>,
    pli_requested: Arc<AtomicBool>,
    audio: Arc<CallAudioChannel>,
    event_tx: broadcast::Sender<BackendEvent>,
) {
    let capture = |worked: &mut bool| {
        let mut encoder: Option<H264Encoder> = None;
        let mut last_dims: Option<(usize, usize)> = None;
        let mut last_keyframe = Instant::now() - Duration::from_secs(10);
        let mut encode_err_logged = false;

        crate::backend::camera::run_camera_capture_session(
            &stop,
            &camera_on,
            |width, height, rgba| {
                *worked = true;
                // Reinitialize OpenH264 if webcam resolution changed.
                if last_dims != Some((width, height)) {
                    encoder = None;
                    last_dims = Some((width, height));
                    last_keyframe = Instant::now() - Duration::from_secs(10);
                }
                if encoder.is_none() {
                    match create_h264_encoder() {
                        Ok(enc) => encoder = Some(enc),
                        Err(err) => {
                            if !encode_err_logged {
                                tracing::warn!("Failed to initialize outgoing H.264 encoder: {err}");
                                encode_err_logged = true;
                            }
                            return;
                        }
                    }
                }
                let Some(enc) = encoder.as_mut() else {
                    return;
                };
                // Force IDR on first frame, on peer PLI (`0x05`), or every 3 seconds for resilience.
                let periodic_idr = last_keyframe.elapsed() >= Duration::from_secs(3);
                let force_idr = pli_requested.swap(false, Ordering::AcqRel) || periodic_idr;
                match encode_rgba_to_h264_annex_b(enc, width, height, rgba, force_idr) {
                    Ok((annex_b, is_key)) if !annex_b.is_empty() => {
                        if is_key {
                            last_keyframe = Instant::now();
                        }
                        let mut packet = Vec::with_capacity(2 + annex_b.len());
                        packet.push(0x04);
                        packet.push(u8::from(is_key));
                        packet.extend_from_slice(&annex_b);
                        audio.send_owned(packet);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        if !encode_err_logged {
                            tracing::warn!("Outgoing H.264 encode error: {err}");
                            encode_err_logged = true;
                        }
                    }
                }
            },
        )
    };
    run_while_camera_on(&stop, &camera_on, CAMERA_RETRY_DELAY, capture, |reason| {
        let _ = event_tx.send(BackendEvent::CallCameraFailed(reason));
    });
}

fn find_input_candidates(host: &cpal::Host, preferred: Option<&str>) -> Vec<cpal::Device> {
    let mut out = Vec::new();
    let mut seen_names = std::collections::HashSet::new();
    if let Some(pref) = preferred {
        if let Ok(devs) = host.input_devices() {
            for dev in devs {
                if let Ok(name) = dev.name() {
                    if name == pref && seen_names.insert(name) {
                        out.push(dev);
                        break;
                    }
                }
            }
        }
    }
    if let Some(def) = host.default_input_device() {
        let name = def.name().unwrap_or_default();
        if seen_names.insert(name) {
            out.push(def);
        }
    }
    // On Linux ALSA, `default` may occasionally point at a non-capture card while `pipewire` /
    // `pulse` or another capture PCM succeeds; keep a short prioritized fallback list.
    #[cfg(target_os = "linux")]
    if let Ok(devs) = host.input_devices() {
        let mut fallback: Vec<(u8, String, cpal::Device)> = Vec::new();
        for dev in devs {
            let Ok(name) = dev.name() else { continue };
            if seen_names.contains(&name) {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let prio = if lower == "pipewire" {
                0
            } else if lower == "pulse" {
                1
            } else if lower == "default" {
                2
            } else if lower.starts_with("sysdefault") {
                3
            } else {
                continue;
            };
            fallback.push((prio, name, dev));
        }
        fallback.sort_by_key(|(p, _, _)| *p);
        for (_, name, dev) in fallback {
            if seen_names.insert(name) {
                out.push(dev);
            }
        }
    }
    out
}

fn find_output_candidates(host: &cpal::Host, preferred: Option<&str>) -> Vec<cpal::Device> {
    let mut out = Vec::new();
    let mut seen_names = std::collections::HashSet::new();
    if let Some(pref) = preferred {
        if let Ok(devs) = host.output_devices() {
            for dev in devs {
                if let Ok(name) = dev.name() {
                    if name == pref && seen_names.insert(name) {
                        out.push(dev);
                        break;
                    }
                }
            }
        }
    }
    if let Some(def) = host.default_output_device() {
        let name = def.name().unwrap_or_default();
        if seen_names.insert(name) {
            out.push(def);
        }
    }
    out
}

fn run_call_cpal_thread(
    stop: Arc<AtomicBool>,
    speaker_ring: Arc<PcmRingBuffer>,
    mic_ring: Arc<PcmRingBuffer>,
    preferred_input: Option<String>,
    preferred_output: Option<String>,
) {
    let host = cpal::default_host();

    let mut output_stream = None;
    for dev in find_output_candidates(&host, preferred_output.as_deref()) {
        let dev_name = dev.name().unwrap_or_else(|_| "<unknown>".to_string());
        match build_call_output_stream(&dev, Arc::clone(&speaker_ring)) {
            Ok(stream) => {
                if let Err(err) = stream.play() {
                    tracing::warn!("Failed to start call audio output stream ({dev_name}): {err}");
                } else {
                    tracing::info!("Call audio output started on '{dev_name}'");
                    output_stream = Some(stream);
                    break;
                }
            }
            Err(err) => {
                tracing::warn!("Failed to open call output device '{dev_name}': {err}");
            }
        }
    }
    if output_stream.is_none() {
        tracing::info!("No audio output device available; running call playback in silent mode");
    }

    let mut input_stream = None;
    for dev in find_input_candidates(&host, preferred_input.as_deref()) {
        let dev_name = dev.name().unwrap_or_else(|_| "<unknown>".to_string());
        match build_call_input_stream(&dev, Arc::clone(&mic_ring)) {
            Ok(stream) => {
                if let Err(err) = stream.play() {
                    tracing::warn!("Failed to start call audio input stream ({dev_name}): {err}");
                } else {
                    tracing::info!("Call audio microphone capture started on '{dev_name}'");
                    input_stream = Some(stream);
                    break;
                }
            }
            Err(err) => {
                tracing::warn!("Failed to open call input device '{dev_name}': {err}");
            }
        }
    }
    if input_stream.is_none() {
        tracing::warn!("No microphone input device could be opened; call capture running in headless mode");
    }

    while !stop.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(40));
    }

    drop(input_stream);
    drop(output_stream);
}

fn pick_supported_output_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, String> {
    if let Ok(def) = device.default_output_config() {
        return Ok(def);
    }
    let configs = device
        .supported_output_configs()
        .map_err(|e| format!("Failed to query supported output configs: {e}"))?;
    configs
        .filter(|c| c.channels() >= 1 && c.channels() <= 8)
        .min_by_key(|c| (c.channels().abs_diff(2), c.sample_format() != SampleFormat::F32))
        .map(|c| {
            let rate = if c.min_sample_rate().0 <= 48_000 && 48_000 <= c.max_sample_rate().0 {
                cpal::SampleRate(48_000)
            } else {
                c.max_sample_rate()
            };
            c.with_sample_rate(rate)
        })
        .ok_or_else(|| "No compatible output stream config found".to_string())
}

fn pick_supported_input_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, String> {
    if let Ok(def) = device.default_input_config() {
        return Ok(def);
    }
    let configs = device
        .supported_input_configs()
        .map_err(|e| format!("Failed to query supported input configs: {e}"))?;
    configs
        .filter(|c| c.channels() >= 1 && c.channels() <= 8)
        .min_by_key(|c| {
            (
                c.channels().abs_diff(1),
                !matches!(
                    c.sample_format(),
                    SampleFormat::F32 | SampleFormat::I16 | SampleFormat::I32
                ),
            )
        })
        .map(|c| {
            let rate = if c.min_sample_rate().0 <= CALL_SAMPLE_RATE
                && CALL_SAMPLE_RATE <= c.max_sample_rate().0
            {
                cpal::SampleRate(CALL_SAMPLE_RATE)
            } else if c.min_sample_rate().0 <= 48_000 && 48_000 <= c.max_sample_rate().0 {
                cpal::SampleRate(48_000)
            } else {
                c.min_sample_rate()
            };
            c.with_sample_rate(rate)
        })
        .ok_or_else(|| "No compatible input stream config found".to_string())
}

struct OutputResampler {
    ring: Arc<PcmRingBuffer>,
    cur: f32,
    next: f32,
    frac: f64,
    step: f64,
    primed: bool,
}

impl OutputResampler {
    fn new(ring: Arc<PcmRingBuffer>, dst_rate: u32) -> Self {
        Self {
            ring,
            cur: 0.0,
            next: 0.0,
            frac: 0.0,
            step: CALL_SAMPLE_RATE as f64 / dst_rate.max(1) as f64,
            primed: false,
        }
    }

    #[inline]
    fn pop_f32(&self) -> f32 {
        self.ring
            .pop()
            .map_or(0.0, |s| (s as f32 / i16::MAX as f32).clamp(-1.0, 1.0))
    }

    #[inline]
    fn next_sample(&mut self) -> f32 {
        if !self.primed {
            let Some(s0) = self.ring.pop() else {
                return 0.0;
            };
            self.cur = (s0 as f32 / i16::MAX as f32).clamp(-1.0, 1.0);
            self.next = self.pop_f32();
            self.frac = 0.0;
            self.primed = true;
        }
        let out = self.cur + (self.next - self.cur) * (self.frac as f32);
        self.frac += self.step;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            self.cur = self.next;
            self.next = self.pop_f32();
        }
        out
    }
}

fn build_call_output_stream(
    device: &cpal::Device,
    speaker_ring: Arc<PcmRingBuffer>,
) -> Result<cpal::Stream, String> {
    let supported = pick_supported_output_config(device)?;
    let sample_format = supported.sample_format();
    let dst_rate = supported.sample_rate().0;
    let channels = (supported.channels() as usize).max(1);
    let config: StreamConfig = supported.into();

    let err_fn = |err| tracing::warn!("cpal output stream error: {err}");
    let mut resampler = OutputResampler::new(speaker_ring, dst_rate);

    match sample_format {
        SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        frame.fill(resampler.next_sample());
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build f32 output stream: {e}")),
        SampleFormat::I16 => device
            .build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        let sample = resampler.next_sample();
                        let v = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                        frame.fill(v);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build i16 output stream: {e}")),
        SampleFormat::U16 => device
            .build_output_stream(
                &config,
                move |data: &mut [u16], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        let norm = (resampler.next_sample().clamp(-1.0, 1.0) + 1.0) * 0.5;
                        let v = (norm * u16::MAX as f32).round() as u16;
                        frame.fill(v);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build u16 output stream: {e}")),
        SampleFormat::I32 => device
            .build_output_stream(
                &config,
                move |data: &mut [i32], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        let sample = resampler.next_sample().clamp(-1.0, 1.0) as f64;
                        let v = (sample * i32::MAX as f64).round() as i32;
                        frame.fill(v);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build i32 output stream: {e}")),
        SampleFormat::U32 => device
            .build_output_stream(
                &config,
                move |data: &mut [u32], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        let norm = (resampler.next_sample().clamp(-1.0, 1.0) as f64 + 1.0) * 0.5;
                        let v = (norm * u32::MAX as f64).round() as u32;
                        frame.fill(v);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build u32 output stream: {e}")),
        SampleFormat::F64 => device
            .build_output_stream(
                &config,
                move |data: &mut [f64], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        frame.fill(resampler.next_sample() as f64);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build f64 output stream: {e}")),
        SampleFormat::I8 => device
            .build_output_stream(
                &config,
                move |data: &mut [i8], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        let sample = resampler.next_sample();
                        let v = (sample.clamp(-1.0, 1.0) * i8::MAX as f32).round() as i8;
                        frame.fill(v);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build i8 output stream: {e}")),
        SampleFormat::U8 => device
            .build_output_stream(
                &config,
                move |data: &mut [u8], _| {
                    for frame in data.chunks_exact_mut(channels) {
                        let norm = (resampler.next_sample().clamp(-1.0, 1.0) + 1.0) * 0.5;
                        let v = (norm * u8::MAX as f32).round() as u8;
                        frame.fill(v);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build u8 output stream: {e}")),
        other => Err(format!("Unsupported output sample format: {other:?}")),
    }
}

fn build_input_stream_any_format<F>(
    device: &cpal::Device,
    sample_format: SampleFormat,
    config: &StreamConfig,
    mut process_f32: F,
) -> Result<cpal::Stream, String>
where
    F: FnMut(&[f32]) + Send + 'static,
{
    let err_fn = |err| tracing::warn!("cpal input stream error: {err}");
    match sample_format {
        SampleFormat::F32 => device
            .build_input_stream(config, move |data: &[f32], _| process_f32(data), err_fn, None)
            .map_err(|e| format!("Failed to build f32 input stream: {e}")),
        SampleFormat::I16 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        buf.clear();
                        buf.extend(data.iter().map(|&s| s as f32 / i16::MAX as f32));
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build i16 input stream: {e}"))
        }
        SampleFormat::U16 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[u16], _| {
                        buf.clear();
                        buf.extend(
                            data.iter()
                                .map(|&s| (s as f32 / u16::MAX as f32) * 2.0 - 1.0),
                        );
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build u16 input stream: {e}"))
        }
        SampleFormat::I32 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[i32], _| {
                        buf.clear();
                        buf.extend(
                            data.iter()
                                .map(|&s| (s as f64 / i32::MAX as f64) as f32),
                        );
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build i32 input stream: {e}"))
        }
        SampleFormat::U32 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[u32], _| {
                        buf.clear();
                        buf.extend(
                            data.iter()
                                .map(|&s| ((s as f64 / u32::MAX as f64) * 2.0 - 1.0) as f32),
                        );
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build u32 input stream: {e}"))
        }
        SampleFormat::F64 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[f64], _| {
                        buf.clear();
                        buf.extend(data.iter().map(|&s| s as f32));
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build f64 input stream: {e}"))
        }
        SampleFormat::I8 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[i8], _| {
                        buf.clear();
                        buf.extend(data.iter().map(|&s| s as f32 / i8::MAX as f32));
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build i8 input stream: {e}"))
        }
        SampleFormat::U8 => {
            let mut buf = Vec::<f32>::new();
            device
                .build_input_stream(
                    config,
                    move |data: &[u8], _| {
                        buf.clear();
                        buf.extend(
                            data.iter()
                                .map(|&s| (s as f32 / u8::MAX as f32) * 2.0 - 1.0),
                        );
                        process_f32(&buf);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("Failed to build u8 input stream: {e}"))
        }
        other => Err(format!("Unsupported input sample format: {other:?}")),
    }
}

fn build_call_input_stream(
    device: &cpal::Device,
    mic_ring: Arc<PcmRingBuffer>,
) -> Result<cpal::Stream, String> {
    let supported = pick_supported_input_config(device)?;
    let sample_format = supported.sample_format();
    let src_rate = supported.sample_rate().0;
    let channels = (supported.channels() as usize).max(1);
    let config: StreamConfig = supported.into();

    let inv_ch = 1.0f32 / channels as f32;
    let step = src_rate.max(1) as f64 / CALL_SAMPLE_RATE as f64;
    let mut prev_sample = 0.0f32;
    let mut has_prev = false;
    let mut pos = 0.0f64;

    let process_f32 = move |interleaved_f32: &[f32]| {
        if interleaved_f32.is_empty() {
            return;
        }
        let mut batch = [0i16; 256];
        let mut batch_len = 0usize;

        for frame in interleaved_f32.chunks_exact(channels) {
            let mut sum = 0.0f32;
            for &s in frame {
                sum += s;
            }
            let cur = (sum * inv_ch).clamp(-1.0, 1.0);
            if !has_prev {
                prev_sample = cur;
                has_prev = true;
                pos = 0.0;
                continue;
            }
            while pos < 1.0 {
                let interp = prev_sample + (cur - prev_sample) * (pos as f32);
                batch[batch_len] = (interp.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                batch_len += 1;
                if batch_len == batch.len() {
                    mic_ring.push_slice(&batch);
                    batch_len = 0;
                }
                pos += step;
            }
            pos -= 1.0;
            prev_sample = cur;
        }

        if batch_len > 0 {
            mic_ring.push_slice(&batch[..batch_len]);
        }
    };

    build_input_stream_any_format(device, sample_format, &config, process_f32)
}

fn run_voice_record_cpal_thread(
    stop: Arc<AtomicBool>,
    recorder: Arc<CallRecorder>,
    preferred_input: Option<String>,
) {
    let host = cpal::default_host();
    let mut stream = None;
    for device in find_input_candidates(&host, preferred_input.as_deref()) {
        let Ok(supported) = pick_supported_input_config(&device) else {
            continue;
        };
        let sample_format = supported.sample_format();
        let src_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let config: StreamConfig = supported.into();
        let rec = Arc::clone(&recorder);
        if let Ok(s) = build_input_stream_any_format(&device, sample_format, &config, move |data| {
            let pcm =
                resample_interleaved_f32_to_mono_i16(data, channels, src_rate, CALL_SAMPLE_RATE);
            let _ = rec.push_pcm_i16(&pcm);
        }) {
            if s.play().is_ok() {
                stream = Some(s);
                break;
            }
        }
    }
    if let Some(stream) = stream {
        while !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(30));
        }
        drop(stream);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn opus_16khz_voip_encode_decode_roundtrip() {
        let mut encoder = create_opus_encoder().unwrap();
        let mut decoder = create_opus_decoder().unwrap();

        // Synthesize 440 Hz sine wave (320 samples = 20 ms at 16 kHz).
        let mut input = [0i16; CALL_FRAME_SAMPLES];
        for (i, sample) in input.iter_mut().enumerate() {
            let t = i as f32 / CALL_SAMPLE_RATE as f32;
            *sample = ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 12_000.0) as i16;
        }

        let mut packet = vec![0u8; 1275];
        let mut decoded = [0i16; CALL_FRAME_SAMPLES];
        let mut total_energy = 0i64;

        // Encode/decode a few consecutive frames so Opus settles cleanly.
        for _ in 0..4 {
            let len = encoder.encode(&input, &mut packet).unwrap();
            assert!(len > 0 && len <= 1275);
            let out_samples = decoder.decode(&packet[..len], &mut decoded, false).unwrap();
            assert_eq!(out_samples, CALL_FRAME_SAMPLES);
            total_energy += decoded.iter().map(|&s| (s as i64).abs()).sum::<i64>();
        }
        assert!(total_energy > 0, "decoded Opus audio should be non-silent");

        // Verify packet-loss concealment produces a full 320-sample frame without error.
        let concealed = decoder.conceal(&mut decoded).unwrap();
        assert_eq!(concealed, CALL_FRAME_SAMPLES);
    }

    #[test]
    fn openh264_encode_decode_annex_b_roundtrip() {
        let width = 64usize;
        let height = 48usize;
        let mut rgba = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let idx = (y * width + x) * 4;
                rgba[idx] = ((x * 4) % 256) as u8; // R
                rgba[idx + 1] = ((y * 5) % 256) as u8; // G
                rgba[idx + 2] = 180; // B
                rgba[idx + 3] = 255; // A
            }
        }

        let mut encoder = create_h264_encoder().unwrap();
        let (annex_b, is_keyframe) =
            encode_rgba_to_h264_annex_b(&mut encoder, width, height, &rgba, true).unwrap();
        assert!(!annex_b.is_empty());
        assert!(is_keyframe);

        let mut decoder = H264Decoder::new().unwrap();
        let decoded = decode_h264_annex_b_to_rgba(&mut decoder, &annex_b).unwrap();
        let (dw, dh, out_rgba) = decoded.expect("expected decoded RGBA8 frame from keyframe");
        assert_eq!(dw, width as u32);
        assert_eq!(dh, height as u32);
        assert_eq!(out_rgba.len(), width * height * 4);
    }

    #[test]
    fn wav_recorder_writes_valid_header_and_finalizes_sizes() {
        let dir = temp_dir("zalo-call-rec");
        let rec = CallRecorder::new(dir.clone());

        assert_eq!(rec.stop().unwrap(), None);

        let path = rec.start("call-99", "Alice Nguyen").unwrap();
        rec.push_pcm_i16(&[0, 1000, -1000, 32767]).unwrap();
        let stopped = rec.stop().unwrap();
        assert_eq!(stopped.as_deref(), Some(PathBuf::from(&path).as_path()));

        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 8);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().unwrap()),
            CALL_SAMPLE_RATE
        );
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_recording_without_a_sample_leaves_nothing_behind() {
        let dir = temp_dir("zalo-call-rec-empty");
        let rec = CallRecorder::new(dir.clone());

        rec.start("call-1", "Alice").unwrap();
        assert_eq!(rec.stop().unwrap(), None);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_recording_beep_is_short_quiet_and_repeats() {
        let rate = CALL_SAMPLE_RATE as usize;
        let mut audio = vec![0i16; rate * 31];
        let mut beep = BeepTone::new();
        // In frames, as a call delivers it.
        for frame in audio.chunks_mut(CALL_FRAME_SAMPLES) {
            beep.mix_into(frame);
        }

        let loudest = |from: usize, to: usize| audio[from..to].iter().map(|s| s.unsigned_abs()).max().unwrap();
        let quarter = rate / 4;
        for start in [0, 15 * rate, 30 * rate] {
            let peak = loudest(start, start + quarter);
            assert!((2_000..=2_700).contains(&peak), "beep at {start}: {peak}");
        }
        assert_eq!(loudest(quarter, 15 * rate), 0);
        assert_eq!(loudest(15 * rate + quarter, 30 * rate), 0);

        // It is added to what is said, and never wraps around.
        let mut loud = vec![i16::MAX; quarter];
        BeepTone::new().mix_into(&mut loud);
        assert!(loud.iter().all(|&s| s > 0));
        assert!(loud.contains(&i16::MAX));
    }

    #[test]
    fn a_camera_that_keeps_failing_is_turned_off_once() {
        let stop = AtomicBool::new(false);
        let camera_on = AtomicBool::new(true);
        let attempts = AtomicUsize::new(0);
        let reasons = Mutex::new(Vec::new());
        run_while_camera_on(
            &stop,
            &camera_on,
            Duration::ZERO,
            |_| {
                attempts.fetch_add(1, Ordering::Relaxed);
                Err("No webcam found".to_string())
            },
            |reason| {
                reasons.lock().unwrap().push(reason);
                stop.store(true, Ordering::Release);
            },
        );
        assert_eq!(attempts.load(Ordering::Relaxed), CAMERA_ATTEMPTS as usize);
        assert!(!camera_on.load(Ordering::Acquire));
        assert_eq!(*reasons.lock().unwrap(), ["No webcam found"]);
    }

    #[test]
    fn a_camera_that_is_only_busy_for_a_moment_stays_on() {
        let stop = AtomicBool::new(false);
        let camera_on = AtomicBool::new(true);
        let attempts = AtomicUsize::new(0);
        run_while_camera_on(
            &stop,
            &camera_on,
            Duration::ZERO,
            |worked| match attempts.fetch_add(1, Ordering::Relaxed) {
                0 => Err("Busy".to_string()),
                1..=5 => {
                    // Pictures came, then it was unplugged and plugged in again.
                    *worked = true;
                    Err("Unplugged".to_string())
                }
                _ => {
                    stop.store(true, Ordering::Release);
                    Ok(())
                }
            },
            |reason| panic!("gave up: {reason}"),
        );
        assert!(camera_on.load(Ordering::Acquire));
    }

    #[test]
    fn linear_pcm_resampling_handles_downsampling_and_upsampling() {
        // 48 kHz stereo (960 frames = 20 ms) → 16 kHz mono (320 samples)
        let mut stereo_48k = Vec::with_capacity(960 * 2);
        for i in 0..960 {
            let v = (i as f32 / 960.0) * 0.5;
            stereo_48k.push(v);
            stereo_48k.push(v);
        }
        let mono_16k = resample_interleaved_f32_to_mono_i16(&stereo_48k, 2, 48_000, 16_000);
        assert_eq!(mono_16k.len(), 320);
        assert!(mono_16k[0].abs() < 200);
        assert!(mono_16k[319] > 14_000);

        // 16 kHz mono (320 samples) → 48 kHz mono (960 samples)
        let up_48k = resample_linear_i16(&mono_16k, 16_000, 48_000);
        assert_eq!(up_48k.len(), 960);
    }

    #[tokio::test]
    async fn ws_audio_channel_forwards_binary_frames_and_auth_header() {
        use axum::extract::ws::{Message as AxumWsMessage, WebSocketUpgrade};
        use axum::http::{HeaderMap, StatusCode};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use axum::Router;

        let expected_token = "test-daemon-call-token-42";
        let observed_auth = Arc::new(Mutex::new(None::<String>));
        let observed_auth_srv = Arc::clone(&observed_auth);

        let app = Router::new().route(
            "/ws/call-audio",
            get(move |headers: HeaderMap, ws: WebSocketUpgrade| {
                let observed_auth_srv = Arc::clone(&observed_auth_srv);
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    if let Ok(mut guard) = observed_auth_srv.lock() {
                        *guard = auth.clone();
                    }
                    if auth.as_deref() != Some("Bearer test-daemon-call-token-42") {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    ws.on_upgrade(|mut socket| async move {
                        while let Some(Ok(msg)) = socket.next().await {
                            match msg {
                                AxumWsMessage::Binary(data) => {
                                    if socket.send(AxumWsMessage::Binary(data)).await.is_err() {
                                        break;
                                    }
                                }
                                AxumWsMessage::Close(_) => break,
                                _ => {}
                            }
                        }
                    })
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ws_url = format!("ws://{addr}/ws/call-audio");
        let ws_chan = WsAudioChannel::connect(ws_url, Some(expected_token.to_string())).unwrap();
        let channel = CallAudioChannel::WebSocket(ws_chan);

        // Send a 0x01 Opus-shaped binary frame (type=0x01, seq=7, ts=320, payload=[0xaa, 0xbb, 0xcc]).
        let mut frame = vec![0x01u8];
        frame.extend_from_slice(&7u16.to_be_bytes());
        frame.extend_from_slice(&320u32.to_be_bytes());
        frame.extend_from_slice(&[0xaa, 0xbb, 0xcc]);

        channel.send_owned(frame.clone());

        let poll = channel.next(Duration::from_secs(3)).await;
        assert_eq!(poll, AudioPoll::Frame(frame));

        assert_eq!(
            observed_auth.lock().unwrap().as_deref(),
            Some("Bearer test-daemon-call-token-42")
        );

        // Idle timeout should return AudioPoll::Timeout while still connected.
        let idle = channel.next(Duration::from_millis(40)).await;
        assert_eq!(idle, AudioPoll::Timeout);

        // Closing the channel should cleanly transition next() to AudioPoll::Closed.
        channel.close();
        let closed = channel.next(Duration::from_secs(1)).await;
        assert_eq!(closed, AudioPoll::Closed);

        server_task.abort();
    }

    #[test]
    fn pcm_ring_buffer_basic_push_pop_and_empty() {
        let ring = PcmRingBuffer::new(10);
        assert_eq!(ring.buf.len(), 64);

        // Empty pops return None / 0.
        assert_eq!(ring.pop(), None);
        let mut out = [99i16; 4];
        assert_eq!(ring.pop_slice(&mut out), 0);
        assert_eq!(out, [99i16; 4]);

        // Basic push_slice + pop + pop_slice.
        let input = [10i16, -20, 300, -4000, i16::MIN, i16::MAX];
        assert_eq!(ring.push_slice(&input), input.len());
        assert_eq!(ring.pop(), Some(10));
        assert_eq!(ring.pop(), Some(-20));

        let mut rest = [0i16; 8];
        assert_eq!(ring.pop_slice(&mut rest), 4);
        assert_eq!(&rest[..4], &[300, -4000, i16::MIN, i16::MAX]);
        assert_eq!(ring.pop(), None);
    }

    #[test]
    fn pcm_ring_buffer_wrap_around_and_backpressure() {
        let ring = PcmRingBuffer::new(64);
        assert_eq!(ring.buf.len(), 64);

        // Fill to full capacity (64) and verify backpressure drops excess without overwriting.
        let first: Vec<i16> = (0..64).collect();
        assert_eq!(ring.push_slice(&first), 64);
        assert_eq!(ring.push_slice(&[999, 1000, 1001]), 0);

        // Drain 40 samples, leaving 40..64 in the ring.
        let mut chunk = [0i16; 40];
        assert_eq!(ring.pop_slice(&mut chunk), 40);
        assert_eq!(chunk.as_slice(), (0..40).collect::<Vec<i16>>().as_slice());

        // Push 50 samples across the power-of-2 wrap boundary; only 40 fit.
        let second: Vec<i16> = (100..150).collect();
        assert_eq!(ring.push_slice(&second), 40);
        assert_eq!(ring.push_slice(&[777]), 0);

        // Drain all 64 samples (24 tail from `first` + 40 wrapped from `second`).
        let mut full = [0i16; 64];
        assert_eq!(ring.pop_slice(&mut full), 64);
        let mut expected: Vec<i16> = (40..64).collect();
        expected.extend(100..140);
        assert_eq!(full.as_slice(), expected.as_slice());
        assert_eq!(ring.pop(), None);

        // Multiple consecutive wrap-around cycles.
        for cycle in 0..8i16 {
            let base = cycle * 100;
            let data: Vec<i16> = (0..45).map(|i| base + i).collect();
            assert_eq!(ring.push_slice(&data), 45);
            let mut got = [0i16; 45];
            assert_eq!(ring.pop_slice(&mut got), 45);
            assert_eq!(got.as_slice(), data.as_slice());
        }
        assert_eq!(ring.pop(), None);
    }
}
