/**
 * M3E Login Screen — faithful desktop counterpart of Android `LoginScreen.kt`.
 * Features Cookie9Sided hero, crisp pixelated 260px QR card, "Scanned by...",
 * Get QR code, Retry now, Help card, logged-out banners, and Settings trigger.
 */
import { useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { ContainedLoadingIndicator, Cookie9Sided } from "../components/M3EPrimitives";
import type { SessionStatus } from "../state/models";

function loggedOutNoteFor(status: SessionStatus): string | null {
  if (status.state !== "logged_out") return null;
  if (status.loggedOutReason === "elsewhere") {
    return "You were logged out because Zalo Web was opened on another device.";
  }
  if (status.loggedOutReason === "expired") {
    return "Your saved session expired. Scan a fresh QR code to log back in.";
  }
  return null;
}

export interface LoginScreenProps {
  status: SessionStatus;
  onLogin: () => void;
  onRetry: () => void;
  onSettings: () => void;
}

export function LoginScreen({ status, onLogin, onRetry, onSettings }: LoginScreenProps) {
  const [showHelp, setShowHelp] = useState(false);
  const qr = status.qrImage || null;
  const loggedOutNote = loggedOutNoteFor(status);

  return (
    <div
      style={{
        height: "100%",
        width: "100%",
        display: "flex",
        flexDirection: "column",
        background: "var(--md-background)",
      }}
    >
      {/* Top Bar */}
      <div
        style={{
          display: "flex",
          justifyContent: "flex-end",
          alignItems: "center",
          gap: "4px",
          padding: "12px 16px",
        }}
      >
        <button
          type="button"
          class="m3-icon-btn"
          title="How to log in"
          aria-label="How to log in"
          onClick={() => setShowHelp((v) => !v)}
        >
          <Icon name="help" size={22} />
        </button>
        <button
          type="button"
          class="m3-icon-btn"
          title="Settings"
          aria-label="Settings"
          onClick={onSettings}
        >
          <Icon name="settings" size={22} />
        </button>
      </div>

      {/* Main Content */}
      <div
        style={{
          flex: 1,
          overflowY: "auto",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          padding: "16px 24px 36px",
        }}
      >
        <div
          style={{
            width: "100%",
            maxWidth: "440px",
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            textAlign: "center",
          }}
        >
          {qr ? (
            <>
              <h1 class="t-headline-md" style={{ margin: "0 0 8px" }}>
                Scan to log in
              </h1>
              <p class="t-body-lg t-muted" style={{ margin: "0 0 24px" }}>
                {status.scannedBy
                  ? `Scanned by ${status.scannedBy}. Tap “Log in” on the phone to finish.`
                  : "Scan this code live with the QR scanner in the Zalo app (the QR icon next to search). Zalo doesn't accept a saved picture of it."}
              </p>
              <div class="qr-card">
                <img src={qr} alt="Login QR code" />
              </div>
              <div style={{ marginTop: "20px", display: "flex", gap: "10px" }}>
                <button type="button" class="m3-btn m3-btn-tonal" onClick={onLogin}>
                  <Icon name="refresh" size={18} />
                  Refresh QR
                </button>
              </div>
            </>
          ) : status.state === "logging_in" ? (
            <div style={{ padding: "48px 0" }}>
              <ContainedLoadingIndicator
                label={status.retrying ? "Waiting for a connection…" : "Logging in…"}
              />
            </div>
          ) : (
            <>
              <Cookie9Sided size={132}>
                <Icon name="qr" size={62} />
              </Cookie9Sided>
              <h1 class="t-headline-md" style={{ margin: "28px 0 10px" }}>
                Chat with Zalo, your way
              </h1>
              <p class="t-body-lg t-muted" style={{ margin: "0 0 28px" }}>
                Log in like Zalo on a computer: get a QR code here and confirm it in the Zalo app.
              </p>
            </>
          )}

          {loggedOutNote && (
            <p
              class="t-body-lg"
              style={{ color: "var(--md-error)", margin: "20px 0 0", fontWeight: 500 }}
            >
              {loggedOutNote}
            </p>
          )}

          {status.error && !loggedOutNote && (
            <div
              style={{
                marginTop: "20px",
                width: "100%",
                padding: "14px 18px",
                borderRadius: "20px",
                background: "var(--md-error-container)",
                color: "var(--md-on-error-container)",
                textAlign: "left",
              }}
              class="t-body-md"
            >
              {status.error}
            </div>
          )}

          {showHelp && (
            <div
              style={{
                marginTop: "20px",
                width: "100%",
                padding: "18px 20px",
                borderRadius: "24px",
                background: "var(--md-surface-container-low)",
                textAlign: "left",
              }}
            >
              <div class="t-title-md" style={{ marginBottom: "8px" }}>
                How to log in
              </div>
              <ol
                class="t-body-md t-muted"
                style={{ margin: 0, paddingLeft: "20px", display: "flex", flexDirection: "column", gap: "6px" }}
              >
                <li>Click “Get QR code”.</li>
                <li>
                  Open the Zalo app on your phone and tap the QR scanner icon next to the search bar.
                </li>
                <li>Point your phone camera at the QR code on this PC screen.</li>
                <li>
                  Confirm the login in Zalo. Only one web session can be active at a time, and you
                  can optionally enable Relay in Settings to connect Zalỏ Android through this PC!
                </li>
              </ol>
              <div style={{ display: "flex", justifyContent: "flex-end", marginTop: "10px" }}>
                <button type="button" class="m3-btn m3-btn-text" onClick={() => setShowHelp(false)}>
                  Got it
                </button>
              </div>
            </div>
          )}

          {/* Action Buttons */}
          {!qr && (
            <div
              style={{
                width: "100%",
                marginTop: "24px",
                display: "flex",
                flexDirection: "column",
                gap: "10px",
              }}
            >
              {status.retrying ? (
                <>
                  <button type="button" class="m3-btn m3-btn-filled m3-btn-lg" onClick={onRetry}>
                    Retry now
                  </button>
                  <button type="button" class="m3-btn m3-btn-outlined m3-btn-lg" onClick={onLogin}>
                    Use a QR code instead
                  </button>
                </>
              ) : (
                status.state === "logged_out" && (
                  <>
                    <button type="button" class="m3-btn m3-btn-filled m3-btn-lg" onClick={onLogin}>
                      Get QR code
                    </button>
                    <button
                      type="button"
                      class="m3-btn m3-btn-text"
                      onClick={() => setShowHelp(true)}
                    >
                      How does this work?
                    </button>
                  </>
                )
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
