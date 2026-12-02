/**
 * WebCodecs Opus 16kHz + H.264 Annex B + getUserMedia (AEC/NS/AGC) + JitterBuffer
 * media engine bridged to Tauri's `call_audio_open` / `call_audio_send` / `call_audio_close`.
 */

import type { Transport } from "../api/transport";
import { JitterBuffer } from "../utils/jitterBuffer";

export interface MediaDeviceOption {
  deviceId: string;
  label: string;
  kind: MediaDeviceKind;
}

export interface CallMediaEngineOptions {
  transport: Transport;
  video: boolean;
  audioInputId?: string;
  videoInputId?: string;
  onRemoteVideoFrame?: (frame: VideoFrame) => void;
  onLocalStream?: (stream: MediaStream) => void;
  onError?: (err: string) => void;
}

/**
 * Packet header framing (12 bytes):
 *  - byte 0: payload type (0x01 = Opus 16kHz audio, 0x02 = H.264 Annex B video)
 *  - byte 1: flags (bit 0 = keyframe)
 *  - bytes 2..3: uint16 big-endian sequence number
 *  - bytes 4..7: uint32 big-endian timestamp (ms)
 *  - bytes 8..11: reserved
 */
const PT_OPUS = 0x01;
const PT_H264 = 0x02;
const HEADER_LEN = 12;

export function packMediaFrame(
  pt: number,
  seq: number,
  timestampMs: number,
  keyframe: boolean,
  payload: Uint8Array,
): Uint8Array {
  const out = new Uint8Array(HEADER_LEN + payload.byteLength);
  const view = new DataView(out.buffer);
  out[0] = pt;
  out[1] = keyframe ? 1 : 0;
  view.setUint16(2, seq & 0xffff, false);
  view.setUint32(4, timestampMs >>> 0, false);
  out.set(payload, HEADER_LEN);
  return out;
}

export function unpackMediaFrame(frame: Uint8Array): {
  pt: number;
  keyframe: boolean;
  seq: number;
  timestampMs: number;
  payload: Uint8Array;
} | null {
  if (frame.byteLength <= HEADER_LEN) return null;
  const view = new DataView(frame.buffer, frame.byteOffset, frame.byteLength);
  return {
    pt: frame[0],
    keyframe: (frame[1] & 1) !== 0,
    seq: view.getUint16(2, false),
    timestampMs: view.getUint32(4, false),
    payload: frame.subarray(HEADER_LEN),
  };
}

export async function listMediaDevices(): Promise<MediaDeviceOption[]> {
  if (typeof navigator === "undefined" || !navigator.mediaDevices?.enumerateDevices) {
    return [];
  }
  const devices = await navigator.mediaDevices.enumerateDevices();
  return devices.map((d, i) => ({
    deviceId: d.deviceId,
    label: d.label || `${d.kind} ${i + 1}`,
    kind: d.kind,
  }));
}

export class CallMediaEngine {
  private readonly opts: CallMediaEngineOptions;
  private localStream: MediaStream | null = null;
  private audioCtx: AudioContext | null = null;
  private audioEncoder: AudioEncoder | null = null;
  private audioDecoder: AudioDecoder | null = null;
  private videoEncoder: VideoEncoder | null = null;
  private videoDecoder: VideoDecoder | null = null;
  private jitter = new JitterBuffer<Uint8Array>(3, 28);
  private playoutTimer: ReturnType<typeof setInterval> | null = null;
  private captureTimer: ReturnType<typeof setInterval> | null = null;
  private audioSeq = 0;
  private videoSeq = 0;
  private muted = false;
  private cameraOn = false;
  private started = false;

  constructor(opts: CallMediaEngineOptions) {
    this.opts = opts;
    this.cameraOn = opts.video;
  }

  async start(): Promise<void> {
    if (this.started) return;
    this.started = true;

    try {
      if (typeof navigator !== "undefined" && navigator.mediaDevices?.getUserMedia) {
        this.localStream = await navigator.mediaDevices.getUserMedia({
          audio: {
            deviceId: this.opts.audioInputId ? { exact: this.opts.audioInputId } : undefined,
            echoCancellation: true,
            noiseSuppression: true,
            autoGainControl: true,
            sampleRate: 16000,
            channelCount: 1,
          },
          video: this.opts.video
            ? {
                deviceId: this.opts.videoInputId ? { exact: this.opts.videoInputId } : undefined,
                width: { ideal: 1280 },
                height: { ideal: 720 },
                frameRate: { ideal: 30 },
              }
            : false,
        });
        this.opts.onLocalStream?.(this.localStream);
      }
    } catch (err) {
      this.opts.onError?.(err instanceof Error ? err.message : "Microphone/camera access denied");
    }

    this.initCodecs();

    try {
      await this.opts.transport.callAudioOpen((raw) => this.handleIncomingPacket(raw));
    } catch {
      // Non-Tauri or demo transport no-op
    }

    // 20ms Opus playout loop reading from the 16-bit wrapping JitterBuffer
    this.playoutTimer = setInterval(() => {
      const pop = this.jitter.pop();
      if (pop.kind === "frame" && pop.payload && this.audioDecoder?.state === "configured") {
        try {
          const chunk = new EncodedAudioChunk({
            type: "key",
            timestamp: performance.now() * 1000,
            data: pop.payload,
          });
          this.audioDecoder.decode(chunk);
        } catch {
          // ignore transient decode errors
        }
      }
    }, 20);
  }

  private initCodecs(): void {
    // WebCodecs Opus 16kHz mono
    if (typeof AudioEncoder !== "undefined" && typeof AudioDecoder !== "undefined") {
      try {
        this.audioEncoder = new AudioEncoder({
          output: (chunk) => {
            if (this.muted) return;
            const buf = new Uint8Array(chunk.byteLength);
            chunk.copyTo(buf);
            const packet = packMediaFrame(
              PT_OPUS,
              this.audioSeq++,
              Math.floor(chunk.timestamp / 1000),
              chunk.type === "key",
              buf,
            );
            void this.opts.transport.callAudioSend(packet).catch(() => {});
          },
          error: () => {},
        });
        this.audioEncoder.configure({
          codec: "opus",
          sampleRate: 16000,
          numberOfChannels: 1,
          bitrate: 24_000,
        });

        this.audioDecoder = new AudioDecoder({
          output: (audioData) => {
            this.playDecodedAudio(audioData);
            audioData.close();
          },
          error: () => {},
        });
        this.audioDecoder.configure({
          codec: "opus",
          sampleRate: 16000,
          numberOfChannels: 1,
        });
      } catch {
        // WebCodecs audio unavailable in this browser runtime
      }
    }

    // WebCodecs H.264 Annex B video
    if (this.opts.video && typeof VideoDecoder !== "undefined" && typeof VideoEncoder !== "undefined") {
      try {
        this.videoDecoder = new VideoDecoder({
          output: (frame) => {
            if (this.opts.onRemoteVideoFrame) {
              this.opts.onRemoteVideoFrame(frame);
            } else {
              frame.close();
            }
          },
          error: () => {},
        });
        this.videoDecoder.configure({
          codec: "avc1.42E01F",
          optimizeForLatency: true,
        });

        this.videoEncoder = new VideoEncoder({
          output: (chunk) => {
            if (!this.cameraOn) return;
            const buf = new Uint8Array(chunk.byteLength);
            chunk.copyTo(buf);
            const packet = packMediaFrame(
              PT_H264,
              this.videoSeq++,
              Math.floor(chunk.timestamp / 1000),
              chunk.type === "key",
              buf,
            );
            void this.opts.transport.callAudioSend(packet).catch(() => {});
          },
          error: () => {},
        });
        this.videoEncoder.configure({
          codec: "avc1.42E01F",
          width: 640,
          height: 360,
          bitrate: 900_000,
          framerate: 24,
          avc: { format: "annexb" },
        } as VideoEncoderConfig);
      } catch {
        // WebCodecs video unavailable
      }
    }
  }

  private playDecodedAudio(audioData: AudioData): void {
    if (typeof AudioContext === "undefined") return;
    if (!this.audioCtx) {
      this.audioCtx = new AudioContext({ sampleRate: 16000 });
    }
    const frames = audioData.numberOfFrames;
    const buffer = this.audioCtx.createBuffer(1, frames, audioData.sampleRate);
    const channelData = buffer.getChannelData(0);
    audioData.copyTo(channelData, { planeIndex: 0, format: "f32-planar" });
    const src = this.audioCtx.createBufferSource();
    src.buffer = buffer;
    src.connect(this.audioCtx.destination);
    src.start();
  }

  private handleIncomingPacket(raw: Uint8Array): void {
    const parsed = unpackMediaFrame(raw);
    if (!parsed) return;
    if (parsed.pt === PT_OPUS) {
      this.jitter.push({
        seq: parsed.seq,
        timestamp: parsed.timestampMs,
        payload: parsed.payload,
      });
    } else if (parsed.pt === PT_H264 && this.videoDecoder?.state === "configured") {
      try {
        const chunk = new EncodedVideoChunk({
          type: parsed.keyframe ? "key" : "delta",
          timestamp: parsed.timestampMs * 1000,
          data: parsed.payload,
        });
        this.videoDecoder.decode(chunk);
      } catch {
        // ignore dropped delta frame until next keyframe
      }
    }
  }

  setMuted(muted: boolean): void {
    this.muted = muted;
    this.localStream?.getAudioTracks().forEach((t) => {
      t.enabled = !muted;
    });
  }

  setCameraOn(on: boolean): void {
    this.cameraOn = on;
    this.localStream?.getVideoTracks().forEach((t) => {
      t.enabled = on;
    });
  }

  getJitterStats() {
    return this.jitter.getStats();
  }

  async stop(): Promise<void> {
    this.started = false;
    if (this.playoutTimer) clearInterval(this.playoutTimer);
    if (this.captureTimer) clearInterval(this.captureTimer);
    this.playoutTimer = null;
    this.captureTimer = null;
    this.jitter.reset();

    this.localStream?.getTracks().forEach((t) => t.stop());
    this.localStream = null;

    try {
      this.audioEncoder?.close();
      this.audioDecoder?.close();
      this.videoEncoder?.close();
      this.videoDecoder?.close();
    } catch {
      // ignore
    }
    this.audioEncoder = null;
    this.audioDecoder = null;
    this.videoEncoder = null;
    this.videoDecoder = null;

    if (this.audioCtx) {
      await this.audioCtx.close().catch(() => {});
      this.audioCtx = null;
    }

    await this.opts.transport.callAudioClose().catch(() => {});
  }
}
