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
use std::sync::atomic::{AtomicBool, Ordering};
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
const MAX_SPEAKER_RING_SAMPLES: usize = CALL_SAMPLE_RATE as usize; // 1 second cap
const MAX_MIC_MIX_SAMPLES: usize = CALL_SAMPLE_RATE as usize / 2;

/// Wideband Opus VOIP encoder accepting 16 kHz mono 20 ms (320-sample) frames.
///
/// Internally runs `mousiki::Encoder` at 48 kHz capped to `Bandwidth::Wideband` (16 kHz audio
/// bandwidth), which produces standard Wideband Opus wire packets while avoiding a SILK
/// resampler initialization mismatch in `mousiki 0.2.1` when `api_sample_rate == 16_000`
/// downshifts on low-frequency/silent speech frames.
pub struct OpusCallEncoder {
    inner: mousiki::Encoder,
}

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
        Ok(Self { inner })
    }

    /// Encodes a 20 ms 16 kHz mono frame (`320` i16 samples) into a Wideband Opus packet.
    pub fn encode(&mut self, pcm_16k: &[i16], packet: &mut [u8]) -> Result<usize, String> {
        if pcm_16k.len() != CALL_FRAME_SAMPLES {
            return Err(format!(
                "Expected {CALL_FRAME_SAMPLES} samples (20 ms @ 16 kHz), got {}",
                pcm_16k.len()
            ));
        }
        let pcm_48k = resample_linear_i16(pcm_16k, CALL_SAMPLE_RATE, 48_000);
        self.inner
            .encode(&pcm_48k, packet)
            .map_err(|e| format!("Opus encode failed: {e:?}"))
    }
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

    /// Finalizes the WAV header and closes the active recording, returning its path if active.
    pub fn stop(&self) -> Result<Option<PathBuf>, String> {
        let active = self
            .active
            .lock()
            .map_err(|_| "Call recorder lock poisoned".to_string())?
            .take();
        let Some(mut rec) = active else {
            return Ok(None);
        };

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
    pli_requested: Arc<AtomicBool>,
    preferred_input_device: Mutex<Option<String>>,
    preferred_output_device: Mutex<Option<String>>,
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
            pli_requested: Arc::new(AtomicBool::new(false)),
            preferred_input_device: Mutex::new(None),
            preferred_output_device: Mutex::new(None),
            session: Mutex::new(None),
            voice_recording: Mutex::new(None),
        }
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
    pub fn start_call_media(
        &self,
        core: &Arc<EmbeddedCore>,
        video: bool,
        record_peer: Option<(&str, &str)>,
        event_tx: broadcast::Sender<BackendEvent>,
    ) -> Result<(), String> {
        self.stop_call_media();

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
        self.stop_call_media();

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
        let speaker_pcm = Arc::new(Mutex::new(VecDeque::<i16>::with_capacity(
            CALL_FRAME_SAMPLES * 8,
        )));
        let mic_mix_pcm = Arc::new(Mutex::new(VecDeque::<i16>::with_capacity(
            CALL_FRAME_SAMPLES * 8,
        )));

        self.active.store(true, Ordering::Release);
        self.camera_on.store(video, Ordering::Release);
        self.pli_requested.store(false, Ordering::Release);

        // If joining a video call, proactively request an initial keyframe from peer.
        if video {
            audio.send_owned(vec![0x06]);
        }

        // 1) Async reader task consuming `0x01` (Opus), `0x03` (H.264 Annex B), `0x05` (PLI).
        let reader_task = {
            let audio = Arc::clone(&audio);
            let stop = Arc::clone(&stop);
            let active = Arc::clone(&self.active);
            let jitter = Arc::clone(&jitter);
            let seen_remote_audio = Arc::clone(&seen_remote_audio);
            let pli_requested = Arc::clone(&self.pli_requested);
            let event_tx = event_tx.clone();

            tokio::spawn(async move {
                let mut h264_decoder: Option<H264Decoder> = None;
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
                                        match decode_h264_annex_b_to_rgba(dec, &frame[6..]) {
                                            Ok(Some((width, height, rgba))) => {
                                                let _ = event_tx.send(
                                                    BackendEvent::CallVideoFrame {
                                                        width,
                                                        height,
                                                        rgba,
                                                    },
                                                );
                                            }
                                            Ok(None) => {}
                                            Err(err) => {
                                                tracing::debug!("H.264 decode error: {err}");
                                                if last_pli_sent.elapsed() >= Duration::from_secs(1)
                                                {
                                                    audio.send_owned(vec![0x06]);
                                                    last_pli_sent = Instant::now();
                                                }
                                            }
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

        // 2) 20 ms Opus decode pacer popping from JitterBuffer → speaker ring buffer (+ optional WAV mix).
        let playback_task = {
            let stop = Arc::clone(&stop);
            let jitter = Arc::clone(&jitter);
            let seen_remote_audio = Arc::clone(&seen_remote_audio);
            let speaker_pcm = Arc::clone(&speaker_pcm);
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

                    let packet = jitter.lock().ok().and_then(|mut jb| jb.pop());
                    let decoded_samples = match packet {
                        Some(pkt) => match decoder.decode(&pkt, &mut pcm, false) {
                            Ok(n) => n,
                            Err(_) => decoder.conceal(&mut pcm).unwrap_or(0),
                        },
                        None => decoder.conceal(&mut pcm).unwrap_or(0),
                    };

                    if decoded_samples == 0 {
                        continue;
                    }
                    let slice = &pcm[..decoded_samples.min(CALL_FRAME_SAMPLES)];

                    if let Ok(mut ring) = speaker_pcm.lock() {
                        for &s in slice {
                            ring.push_back(s);
                        }
                        while ring.len() > MAX_SPEAKER_RING_SAMPLES {
                            ring.pop_front();
                        }
                    }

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

        // 3) Dedicated OS thread owning cpal input & output streams (gracefully degrades if headless).
        let preferred_in = self.preferred_input_device.lock().ok().and_then(|g| g.clone());
        let preferred_out = self.preferred_output_device.lock().ok().and_then(|g| g.clone());
        let audio_thread = {
            let stop = Arc::clone(&stop);
            let muted = Arc::clone(&self.muted);
            let audio = Arc::clone(&audio);
            let speaker_pcm = Arc::clone(&speaker_pcm);
            let mic_mix_pcm = Arc::clone(&mic_mix_pcm);
            let has_recorder = recorder.is_some();

            std::thread::Builder::new()
                .name("zalo-call-audio".to_string())
                .spawn(move || {
                    run_call_cpal_thread(
                        stop,
                        muted,
                        audio,
                        speaker_pcm,
                        mic_mix_pcm,
                        has_recorder,
                        preferred_in,
                        preferred_out,
                    );
                })
                .ok()
        };

        // 4) Dedicated OS thread capturing webcam frames whenever `camera_on` is true, encoding
        //    H.264 Annex B (with initial + PLI + periodic keyframes), and sending `0x04` packets.
        let camera_thread = {
            let stop = Arc::clone(&stop);
            let camera_on = Arc::clone(&self.camera_on);
            let pli_requested = Arc::clone(&self.pli_requested);
            let audio = Arc::clone(&audio);

            std::thread::Builder::new()
                .name("zalo-call-camera".to_string())
                .spawn(move || {
                    run_call_camera_thread(stop, camera_on, pli_requested, audio);
                })
                .ok()
        };

        let session = ActiveCallSession {
            stop,
            audio,
            reader_task,
            playback_task,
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
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    pub fn set_camera_on(&self, on: bool) {
        self.camera_on.store(on, Ordering::Release);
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

fn run_call_camera_thread(
    stop: Arc<AtomicBool>,
    camera_on: Arc<AtomicBool>,
    pli_requested: Arc<AtomicBool>,
    audio: Arc<CallAudioChannel>,
) {
    while !stop.load(Ordering::Acquire) {
        if !camera_on.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(80));
            continue;
        }

        let mut encoder: Option<H264Encoder> = None;
        let mut last_dims: Option<(usize, usize)> = None;
        let mut last_keyframe = Instant::now() - Duration::from_secs(10);
        let mut encode_err_logged = false;

        let res = crate::backend::camera::run_camera_capture_session(
            &stop,
            &camera_on,
            |width, height, rgba| {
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
        );

        if let Err(err) = res {
            tracing::warn!("Call camera capture unavailable: {err}");
            // Back off before retrying so a missing/busy webcam doesn't spin the CPU.
            for _ in 0..25 {
                if stop.load(Ordering::Acquire) || !camera_on.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
    }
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
    muted: Arc<AtomicBool>,
    audio: Arc<CallAudioChannel>,
    speaker_pcm: Arc<Mutex<VecDeque<i16>>>,
    mic_mix_pcm: Arc<Mutex<VecDeque<i16>>>,
    has_recorder: bool,
    preferred_input: Option<String>,
    preferred_output: Option<String>,
) {
    let host = cpal::default_host();

    let mut output_stream = None;
    for dev in find_output_candidates(&host, preferred_output.as_deref()) {
        let dev_name = dev.name().unwrap_or_else(|_| "<unknown>".to_string());
        match build_call_output_stream(&dev, Arc::clone(&speaker_pcm)) {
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
        match build_call_input_stream(
            &dev,
            Arc::clone(&muted),
            Arc::clone(&audio),
            Arc::clone(&mic_mix_pcm),
            has_recorder,
        ) {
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

fn build_call_output_stream(
    device: &cpal::Device,
    speaker_pcm: Arc<Mutex<VecDeque<i16>>>,
) -> Result<cpal::Stream, String> {
    let supported = pick_supported_output_config(device)?;
    let sample_format = supported.sample_format();
    let dst_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let config: StreamConfig = supported.into();

    let err_fn = |err| tracing::warn!("cpal output stream error: {err}");

    let pull_mono_f32 = move |out_frames: usize| -> Vec<f32> {
        let needed_src =
            (((out_frames as f64) * (CALL_SAMPLE_RATE as f64) / (dst_rate.max(1) as f64)).ceil()
                as usize)
                .max(1);
        let mut src_f32 = Vec::with_capacity(needed_src);
        if let Ok(mut ring) = speaker_pcm.lock() {
            for _ in 0..needed_src {
                let s = ring.pop_front().unwrap_or(0);
                src_f32.push(s as f32 / i16::MAX as f32);
            }
        } else {
            src_f32.resize(needed_src, 0.0);
        }
        let mut resampled = resample_linear_f32(&src_f32, CALL_SAMPLE_RATE, dst_rate);
        resampled.resize(out_frames, 0.0);
        resampled
    };

    match sample_format {
        SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = sample;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let v = (sample.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let norm = (sample.clamp(-1.0, 1.0) + 1.0) * 0.5;
                        let v = (norm * u16::MAX as f32).round() as u16;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let v = (sample.clamp(-1.0, 1.0) as f64 * i32::MAX as f64).round() as i32;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let norm = (sample.clamp(-1.0, 1.0) as f64 + 1.0) * 0.5;
                        let v = (norm * u32::MAX as f64).round() as u32;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let v = sample as f64;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let v = (sample.clamp(-1.0, 1.0) * i8::MAX as f32).round() as i8;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
                    let frames = data.len() / channels.max(1);
                    let mono = pull_mono_f32(frames);
                    for (frame_idx, sample) in mono.into_iter().enumerate() {
                        let norm = (sample.clamp(-1.0, 1.0) + 1.0) * 0.5;
                        let v = (norm * u8::MAX as f32).round() as u8;
                        for ch in 0..channels {
                            data[frame_idx * channels + ch] = v;
                        }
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
    process_f32: F,
) -> Result<cpal::Stream, String>
where
    F: Fn(&[f32]) + Send + 'static,
{
    let err_fn = |err| tracing::warn!("cpal input stream error: {err}");
    match sample_format {
        SampleFormat::F32 => device
            .build_input_stream(config, move |data: &[f32], _| process_f32(data), err_fn, None)
            .map_err(|e| format!("Failed to build f32 input stream: {e}")),
        SampleFormat::I16 => device
            .build_input_stream(
                config,
                move |data: &[i16], _| {
                    let buf: Vec<f32> = data.iter().map(|&s| s as f32 / i16::MAX as f32).collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build i16 input stream: {e}")),
        SampleFormat::U16 => device
            .build_input_stream(
                config,
                move |data: &[u16], _| {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&s| (s as f32 / u16::MAX as f32) * 2.0 - 1.0)
                        .collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build u16 input stream: {e}")),
        SampleFormat::I32 => device
            .build_input_stream(
                config,
                move |data: &[i32], _| {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&s| (s as f64 / i32::MAX as f64) as f32)
                        .collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build i32 input stream: {e}")),
        SampleFormat::U32 => device
            .build_input_stream(
                config,
                move |data: &[u32], _| {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&s| ((s as f64 / u32::MAX as f64) * 2.0 - 1.0) as f32)
                        .collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build u32 input stream: {e}")),
        SampleFormat::F64 => device
            .build_input_stream(
                config,
                move |data: &[f64], _| {
                    let buf: Vec<f32> = data.iter().map(|&s| s as f32).collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build f64 input stream: {e}")),
        SampleFormat::I8 => device
            .build_input_stream(
                config,
                move |data: &[i8], _| {
                    let buf: Vec<f32> = data.iter().map(|&s| s as f32 / i8::MAX as f32).collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build i8 input stream: {e}")),
        SampleFormat::U8 => device
            .build_input_stream(
                config,
                move |data: &[u8], _| {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&s| (s as f32 / u8::MAX as f32) * 2.0 - 1.0)
                        .collect();
                    process_f32(&buf);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("Failed to build u8 input stream: {e}")),
        other => Err(format!("Unsupported input sample format: {other:?}")),
    }
}

fn build_call_input_stream(
    device: &cpal::Device,
    muted: Arc<AtomicBool>,
    audio: Arc<CallAudioChannel>,
    mic_mix_pcm: Arc<Mutex<VecDeque<i16>>>,
    has_recorder: bool,
) -> Result<cpal::Stream, String> {
    let supported = pick_supported_input_config(device)?;
    let sample_format = supported.sample_format();
    let src_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let config: StreamConfig = supported.into();

    let encoder = create_opus_encoder()?;
    let state = Arc::new(Mutex::new((
        encoder,
        Vec::<i16>::with_capacity(CALL_FRAME_SAMPLES * 2),
        vec![0u8; 1275],
    )));

    let process_f32 = move |interleaved_f32: &[f32]| {
        let pcm_16k =
            resample_interleaved_f32_to_mono_i16(interleaved_f32, channels, src_rate, CALL_SAMPLE_RATE);
        if pcm_16k.is_empty() {
            return;
        }
        let is_muted = muted.load(Ordering::Acquire);
        let Ok(mut guard) = state.lock() else {
            return;
        };
        let (ref mut enc, ref mut acc, ref mut packet_buf) = *guard;
        if is_muted {
            acc.resize(acc.len() + pcm_16k.len(), 0);
        } else {
            acc.extend_from_slice(&pcm_16k);
        }

        while acc.len() >= CALL_FRAME_SAMPLES {
            let frame_pcm: Vec<i16> = acc.drain(..CALL_FRAME_SAMPLES).collect();
            if has_recorder {
                if let Ok(mut q) = mic_mix_pcm.lock() {
                    for &s in &frame_pcm {
                        q.push_back(s);
                    }
                    while q.len() > MAX_MIC_MIX_SAMPLES {
                        q.pop_front();
                    }
                }
            }
            match enc.encode(&frame_pcm, packet_buf) {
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
}
