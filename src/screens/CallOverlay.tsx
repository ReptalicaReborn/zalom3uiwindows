/**
 * M3E CallOverlay:
 *  - Incoming, outgoing, and connected call UI
 *  - Full-bleed remote <canvas> video rendered from WebCodecs VideoFrame
 *  - Self-view PiP <video>
 *  - Microphone & camera device pickers
 *  - Mute, Camera toggle, Call Recording toggle + live indicator, Hangup
 */
import { useEffect, useRef, useState } from "preact/hooks";
import {
  CallMediaEngine,
  listMediaDevices,
  type MediaDeviceOption,
} from "../calls/callMediaEngine";
import { Icon } from "../components/Icons";
import { Avatar } from "../components/M3EPrimitives";
import type { AppStore, StoreState } from "../state/store";
import { formatDuration } from "../utils/format";

export function CallOverlay({ store, state }: { store: AppStore; state: StoreState }) {
  const { incomingCall, currentCall, callRecordingActive } = state;
  const remoteCanvasRef = useRef<HTMLCanvasElement>(null);
  const localVideoRef = useRef<HTMLVideoElement>(null);
  const engineRef = useRef<CallMediaEngine | null>(null);

  const [muted, setMuted] = useState(false);
  const [cameraOn, setCameraOn] = useState(Boolean(currentCall?.video));
  const [elapsedMs, setElapsedMs] = useState(0);
  const [devices, setDevices] = useState<MediaDeviceOption[]>([]);
  const [audioDeviceId, setAudioDeviceId] = useState("");
  const [videoDeviceId, setVideoDeviceId] = useState("");
  const [showDevices, setShowDevices] = useState(false);

  // Elapsed call timer
  useEffect(() => {
    if (!currentCall || currentCall.state !== "connected" || !currentCall.connectedAt) {
      setElapsedMs(0);
      return;
    }
    const tick = () => setElapsedMs(Math.max(0, Date.now() - currentCall.connectedAt));
    tick();
    const id = setInterval(tick, 1000);
    return () => clearInterval(id);
  }, [currentCall?.state, currentCall?.connectedAt]);

  // Start WebCodecs + getUserMedia + JitterBuffer engine when connected
  useEffect(() => {
    if (!currentCall) return;
    setCameraOn(currentCall.video);
    void listMediaDevices().then(setDevices).catch(() => {});

    const engine = new CallMediaEngine({
      transport: store.client.getTransport(),
      video: currentCall.video,
      audioInputId: audioDeviceId || undefined,
      videoInputId: videoDeviceId || undefined,
      onLocalStream: (stream) => {
        if (localVideoRef.current) {
          localVideoRef.current.srcObject = stream;
        }
      },
      onRemoteVideoFrame: (frame) => {
        const canvas = remoteCanvasRef.current;
        if (canvas) {
          if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
            canvas.width = frame.displayWidth;
            canvas.height = frame.displayHeight;
          }
          const ctx = canvas.getContext("2d");
          ctx?.drawImage(frame, 0, 0, canvas.width, canvas.height);
        }
        frame.close();
      },
    });
    engineRef.current = engine;
    void engine.start();

    return () => {
      void engine.stop();
      engineRef.current = null;
    };
  }, [currentCall?.callId, audioDeviceId, videoDeviceId]);

  if (!incomingCall && !currentCall) return null;

  // Incoming Call Banner/Screen
  if (incomingCall && !currentCall) {
    return (
      <div class="call-overlay" style={{ background: "radial-gradient(circle at top, #1d2b4a, #0d1017)" }}>
        <div class="t-label-lg" style={{ opacity: 0.8 }}>
          {incomingCall.video ? "Incoming Zalo video call" : "Incoming Zalo voice call"}
        </div>

        <div style={{ display: "flex", flexDirection: "column", alignItems: "center", gap: "14px" }}>
          <Avatar
            name={incomingCall.callerName || incomingCall.callerId}
            avatarKey={`user:${incomingCall.callerId}`}
            size={112}
          />
          <div class="t-headline-md">{incomingCall.callerName || incomingCall.callerId}</div>
          {incomingCall.groupName && (
            <div class="t-body-md" style={{ opacity: 0.75 }}>
              Group: {incomingCall.groupName}
            </div>
          )}
        </div>

        <div style={{ display: "flex", gap: "28px" }}>
          <button
            type="button"
            class="m3-btn m3-btn-danger m3-btn-lg"
            style={{ minWidth: "140px" }}
            onClick={() => void store.declineIncomingCall()}
          >
            <Icon name="call_end" size={22} />
            Decline
          </button>
          <button
            type="button"
            class="m3-btn m3-btn-lg"
            style={{ background: "#1E8E3E", color: "#fff", minWidth: "140px" }}
            onClick={() => void store.answerIncomingCall()}
          >
            <Icon name={incomingCall.video ? "videocam" : "call"} size={22} />
            Answer
          </button>
        </div>
      </div>
    );
  }

  // Active / Outgoing Call Overlay
  const call = currentCall!;
  const audioInputs = devices.filter((d) => d.kind === "audioinput");
  const videoInputs = devices.filter((d) => d.kind === "videoinput");

  return (
    <div class="call-overlay">
      {/* Full-bleed remote video canvas */}
      {call.video && (
        <canvas
          ref={remoteCanvasRef}
          style={{
            position: "absolute",
            inset: 0,
            width: "100%",
            height: "100%",
            objectFit: "cover",
            zIndex: 0,
          }}
        />
      )}

      {/* Top status bar */}
      <div
        style={{
          position: "relative",
          zIndex: 2,
          width: "100%",
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
          <span class="t-title-md">{call.callerName}</span>
          <span
            class="t-label-md t-tabular"
            style={{
              padding: "3px 10px",
              borderRadius: "99px",
              background: "rgba(255,255,255,0.14)",
            }}
          >
            {call.state === "connected" ? formatDuration(elapsedMs) : call.state}
          </span>
          {callRecordingActive && (
            <span
              class="t-label-md"
              style={{
                padding: "3px 10px",
                borderRadius: "99px",
                background: "#C93B4B",
                color: "#fff",
                display: "inline-flex",
                alignItems: "center",
                gap: "5px",
              }}
            >
              <Icon name="record" size={13} color="#fff" /> REC
            </span>
          )}
        </div>
        <button
          type="button"
          class="m3-btn m3-btn-tonal"
          style={{ background: "rgba(255,255,255,0.14)", color: "#fff" }}
          onClick={() => setShowDevices((v) => !v)}
        >
          <Icon name="settings" size={18} color="#fff" />
          Devices
        </button>
      </div>

      {/* Center avatar when voice-only or connecting */}
      {(!call.video || call.state !== "connected") && (
        <div
          style={{
            position: "relative",
            zIndex: 2,
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            gap: "14px",
          }}
        >
          <Avatar name={call.callerName} avatarKey={`user:${call.callerId}`} size={116} />
          <div class="t-headline-md">{call.callerName}</div>
          <div class="t-body-md" style={{ opacity: 0.78 }}>
            {call.state === "connected"
              ? formatDuration(elapsedMs)
              : call.outgoing
                ? "Calling…"
                : "Connecting…"}
          </div>
          {call.peerMuted && (
            <span class="t-label-md" style={{ opacity: 0.8 }}>
              Peer microphone muted
            </span>
          )}
        </div>
      )}

      {/* Self-view PiP */}
      {call.video && cameraOn && (
        <video
          ref={localVideoRef}
          autoPlay
          muted
          playsInline
          style={{
            position: "absolute",
            right: "24px",
            bottom: "108px",
            width: "210px",
            height: "130px",
            borderRadius: "18px",
            objectFit: "cover",
            background: "#1c202a",
            border: "2px solid rgba(255,255,255,0.25)",
            zIndex: 3,
          }}
        />
      )}

      {/* Device picker popover */}
      {showDevices && (
        <div
          style={{
            position: "absolute",
            top: "70px",
            right: "24px",
            width: "300px",
            padding: "16px",
            borderRadius: "20px",
            background: "rgba(24, 27, 36, 0.96)",
            border: "1px solid rgba(255,255,255,0.16)",
            zIndex: 5,
            display: "flex",
            flexDirection: "column",
            gap: "10px",
          }}
        >
          <div class="t-label-md">Microphone</div>
          <select
            class="m3-input"
            style={{ background: "#232836", color: "#fff" }}
            value={audioDeviceId}
            onChange={(e) => setAudioDeviceId((e.target as HTMLSelectElement).value)}
          >
            <option value="">System default</option>
            {audioInputs.map((d) => (
              <option key={d.deviceId} value={d.deviceId}>
                {d.label}
              </option>
            ))}
          </select>
          {call.video && (
            <>
              <div class="t-label-md">Camera</div>
              <select
                class="m3-input"
                style={{ background: "#232836", color: "#fff" }}
                value={videoDeviceId}
                onChange={(e) => setVideoDeviceId((e.target as HTMLSelectElement).value)}
              >
                <option value="">System default</option>
                {videoInputs.map((d) => (
                  <option key={d.deviceId} value={d.deviceId}>
                    {d.label}
                  </option>
                ))}
              </select>
            </>
          )}
        </div>
      )}

      {/* Bottom M3E Call Controls */}
      <div
        style={{
          position: "relative",
          zIndex: 2,
          display: "flex",
          alignItems: "center",
          gap: "14px",
          padding: "12px 20px",
          borderRadius: "999px",
          background: "rgba(24, 28, 38, 0.82)",
          backdropFilter: "blur(14px)",
        }}
      >
        <button
          type="button"
          class="m3-icon-btn"
          style={{
            width: "52px",
            height: "52px",
            background: muted ? "#fff" : "rgba(255,255,255,0.16)",
            color: muted ? "#111" : "#fff",
          }}
          title={muted ? "Unmute" : "Mute"}
          onClick={() => {
            const next = !muted;
            setMuted(next);
            engineRef.current?.setMuted(next);
            void store.client.setCallMuted(next).catch(() => {});
          }}
        >
          <Icon name={muted ? "mic_off" : "mic"} size={24} />
        </button>

        <button
          type="button"
          class="m3-icon-btn"
          style={{
            width: "52px",
            height: "52px",
            background: !cameraOn ? "#fff" : "rgba(255,255,255,0.16)",
            color: !cameraOn ? "#111" : "#fff",
          }}
          title={cameraOn ? "Turn camera off" : "Turn camera on"}
          onClick={() => {
            const next = !cameraOn;
            setCameraOn(next);
            engineRef.current?.setCameraOn(next);
            void store.client.setCallCamera(next).catch(() => {});
          }}
        >
          <Icon name={cameraOn ? "videocam" : "videocam_off"} size={24} />
        </button>

        {state.settings.extras.callRecordingEnabled && (
          <button
            type="button"
            class="m3-icon-btn"
            style={{
              width: "52px",
              height: "52px",
              background: callRecordingActive ? "#C93B4B" : "rgba(255,255,255,0.16)",
              color: "#fff",
            }}
            title={callRecordingActive ? "Stop recording" : "Record call"}
            onClick={() => void store.toggleCallRecording()}
          >
            <Icon name={callRecordingActive ? "stop" : "record"} size={24} />
          </button>
        )}

        <button
          type="button"
          class="m3-btn m3-btn-danger"
          style={{ height: "52px", padding: "0 24px" }}
          onClick={() => void store.hangupCall()}
        >
          <Icon name="call_end" size={24} />
          End
        </button>
      </div>
    </div>
  );
}
