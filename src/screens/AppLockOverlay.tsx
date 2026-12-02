/**
 * AppLockOverlay: PIN/passcode lock screen protecting Zalỏ on shared Windows PCs.
 */
import { useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { Cookie9Sided } from "../components/M3EPrimitives";

export function hashPin(pin: string): string {
  // Deterministic lightweight non-plaintext hash for local PIN verification
  let h = 0x811c9dc5;
  for (let i = 0; i < pin.length; i++) {
    h ^= pin.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return `pin_${(h >>> 0).toString(16)}`;
}

export function AppLockOverlay({
  expectedHash,
  onUnlock,
}: {
  expectedHash: string;
  onUnlock: () => void;
}) {
  const [pin, setPin] = useState("");
  const [error, setError] = useState(false);

  const attemptUnlock = () => {
    if (!expectedHash || hashPin(pin) === expectedHash) {
      setError(false);
      onUnlock();
    } else {
      setError(true);
      setPin("");
    }
  };

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 1400,
        background: "var(--md-background)",
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        justifyContent: "center",
        padding: "24px",
        gap: "16px",
      }}
    >
      <Cookie9Sided size={110}>
        <Icon name="lock" size={46} />
      </Cookie9Sided>
      <h2 class="t-headline-sm" style={{ margin: "6px 0 0" }}>
        Zalỏ is locked
      </h2>
      <p class="t-body-md t-muted" style={{ margin: 0 }}>
        Enter your passcode to unlock your conversations.
      </p>
      <div style={{ display: "flex", gap: "8px", width: "100%", maxWidth: "280px" }}>
        <input
          type="password"
          class="m3-input"
          autoFocus
          placeholder="Passcode"
          value={pin}
          onInput={(e) => {
            setPin((e.target as HTMLInputElement).value);
            setError(false);
          }}
          onKeyDown={(e) => {
            if (e.key === "Enter") attemptUnlock();
          }}
        />
        <button type="button" class="m3-btn m3-btn-filled" onClick={attemptUnlock}>
          Unlock
        </button>
      </div>
      {error && (
        <div class="t-body-sm" style={{ color: "var(--md-error)" }}>
          Incorrect passcode. Try again.
        </div>
      )}
    </div>
  );
}
