//! Binary call audio/video bridge (`EmbeddedCore::open_audio`) and optional
//! local WAV call recorder.

use std::fs::{self, File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tauri::async_runtime::JoinHandle;
use tauri::ipc::{Channel, InvokeResponseBody};
use zalo_server::embedded::{AudioPoll, EmbeddedAudio, EmbeddedCore};

use crate::core_manager::sanitize_filename;

const WAV_SAMPLE_RATE: u32 = 48_000;
const WAV_CHANNELS: u16 = 1;
const WAV_BITS_PER_SAMPLE: u16 = 16;

/// Bridges binary frames between `EmbeddedCore::open_audio()` and the frontend via a Tauri v2 `Channel`.
pub struct CallAudioBridge {
    active: Mutex<Option<Arc<EmbeddedAudio>>>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
}

impl CallAudioBridge {
    pub fn new() -> Self {
        Self {
            active: Mutex::new(None),
            reader_task: Mutex::new(None),
        }
    }

    /// Opens the in-process call-audio link and starts streaming incoming binary frames
    /// (`0x01` audio, `0x03` video AU, `0x05` key-frame request) to `on_frame`.
    pub fn open(
        self: &Arc<Self>,
        core: &EmbeddedCore,
        on_frame: Channel<InvokeResponseBody>,
    ) -> Result<(), String> {
        self.close()?;

        let audio = core
            .open_audio()
            .map_err(|(code, reason)| format!("Call audio unavailable ({code}): {reason}"))?;
        let audio = Arc::new(audio);

        {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| "Call audio lock poisoned".to_string())?;
            *guard = Some(Arc::clone(&audio));
        }

        let bridge = Arc::clone(self);
        let audio_for_task = Arc::clone(&audio);
        let handle = tauri::async_runtime::spawn(async move {
            loop {
                match audio_for_task.next(Duration::from_secs(5)).await {
                    AudioPoll::Frame(frame) => {
                        if on_frame.send(InvokeResponseBody::Raw(frame)).is_err() {
                            audio_for_task.close();
                            break;
                        }
                    }
                    AudioPoll::Timeout => continue,
                    AudioPoll::Closed => break,
                }
            }
            if let Ok(mut guard) = bridge.active.lock() {
                if guard
                    .as_ref()
                    .is_some_and(|cur| Arc::ptr_eq(cur, &audio_for_task))
                {
                    *guard = None;
                }
            }
        });

        if let Ok(mut task_guard) = self.reader_task.lock() {
            *task_guard = Some(handle);
        }

        Ok(())
    }

    /// Sends an outgoing binary call frame (`0x02` audio, `0x04` video, `0x06` key-frame request).
    pub fn send(&self, frame: Vec<u8>) -> Result<(), String> {
        if frame.is_empty() {
            return Err("Empty call frame".to_string());
        }
        if !matches!(frame[0], 0x02 | 0x04 | 0x06) {
            return Err(format!("Unsupported outgoing call frame tag: 0x{:02x}", frame[0]));
        }
        let audio = self
            .active
            .lock()
            .map_err(|_| "Call audio lock poisoned".to_string())?
            .clone()
            .ok_or_else(|| "No active call audio link".to_string())?;
        audio.send_owned(frame);
        Ok(())
    }

    /// Cleanly closes the active call audio link and stops the reader task.
    pub fn close(&self) -> Result<(), String> {
        let prev_audio = self
            .active
            .lock()
            .map_err(|_| "Call audio lock poisoned".to_string())?
            .take();
        if let Some(audio) = prev_audio {
            audio.close();
        }
        let prev_task = self
            .reader_task
            .lock()
            .map_err(|_| "Call reader task lock poisoned".to_string())?
            .take();
        if let Some(task) = prev_task {
            task.abort();
        }
        Ok(())
    }
}

impl Default for CallAudioBridge {
    fn default() -> Self {
        Self::new()
    }
}

struct ActiveRecording {
    path: PathBuf,
    file: File,
    data_bytes: u32,
}

/// Optional local WAV call recorder storing recordings under `<root_dir>/recordings/`.
pub struct CallRecorder {
    recordings_dir: PathBuf,
    active: Mutex<Option<ActiveRecording>>,
}

impl CallRecorder {
    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            recordings_dir: root_dir.join("recordings"),
            active: Mutex::new(None),
        }
    }

    /// Starts a new WAV call recording and returns the created file path.
    pub fn start(&self, call_id: &str, peer_name: &str) -> Result<String, String> {
        let _ = self.stop()?;
        fs::create_dir_all(&self.recordings_dir).map_err(|e| {
            format!(
                "Failed to create recordings directory {}: {e}",
                self.recordings_dir.display()
            )
        })?;

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let safe_peer = sanitize_filename(peer_name);
        let safe_call = sanitize_filename(call_id);
        let filename = format!("call-{ts}-{safe_peer}-{safe_call}.wav");
        let path = self.recordings_dir.join(filename);

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|e| format!("Failed to create recording {}: {e}", path.display()))?;

        let header = build_wav_header(0, WAV_SAMPLE_RATE, WAV_CHANNELS, WAV_BITS_PER_SAMPLE);
        file.write_all(&header)
            .map_err(|e| format!("Failed to write WAV header: {e}"))?;

        let path_str = path.to_string_lossy().to_string();
        let mut guard = self
            .active
            .lock()
            .map_err(|_| "Call recorder lock poisoned".to_string())?;
        *guard = Some(ActiveRecording {
            path,
            file,
            data_bytes: 0,
        });

        Ok(path_str)
    }

    /// Appends signed 16-bit PCM samples to the active recording, if any.
    #[allow(dead_code)]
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

    /// Finalizes the WAV header and closes the active recording, returning its path if one was active.
    pub fn stop(&self) -> Result<Option<String>, String> {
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
            WAV_SAMPLE_RATE,
            WAV_CHANNELS,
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

        Ok(Some(rec.path.to_string_lossy().to_string()))
    }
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
    fn wav_recorder_writes_valid_header_and_finalizes_sizes() {
        let dir = temp_dir("zalo-call-rec");
        let rec = CallRecorder::new(dir.clone());

        assert_eq!(rec.stop().unwrap(), None);

        let path = rec.start("call-99", "Alice Nguyen").unwrap();
        rec.push_pcm_i16(&[0, 1000, -1000, 32767]).unwrap();
        let stopped = rec.stop().unwrap();
        assert_eq!(stopped.as_deref(), Some(path.as_str()));

        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 8);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 8);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn call_audio_bridge_rejects_bad_frames_and_when_idle() {
        let bridge = CallAudioBridge::new();
        assert!(bridge.send(vec![]).is_err());
        assert!(bridge.send(vec![0x99, 1, 2]).is_err());
        assert!(bridge.send(vec![0x02, 1, 2]).is_err()); // no active link
        bridge.close().unwrap();
    }
}
