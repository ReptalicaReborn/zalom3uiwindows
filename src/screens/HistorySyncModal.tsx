/**
 * HistorySyncModal: Track 2 history sync status, wavy progress, start/cancel, and live log.
 */
import { useEffect, useState } from "preact/hooks";
import { LinearWavyProgressIndicator, M3Dialog } from "../components/M3EPrimitives";
import type { HistorySyncStatus } from "../state/models";
import type { AppStore } from "../state/store";

export function HistorySyncModal({
  store,
  onClose,
}: {
  store: AppStore;
  onClose: () => void;
}) {
  const [status, setStatus] = useState<HistorySyncStatus | null>(null);

  const pollStatus = async () => {
    const s = await store.client.getHistorySyncStatus().catch(() => null);
    if (s) setStatus(s);
  };

  useEffect(() => {
    void pollStatus();
    const t = setInterval(() => void pollStatus(), 1500);
    return () => clearInterval(t);
  }, []);

  const running = status?.state === "running";

  return (
    <M3Dialog
      title="History Sync"
      wide
      onClose={onClose}
      actions={
        <>
          {running ? (
            <button
              type="button"
              class="m3-btn m3-btn-danger"
              onClick={async () => {
                const s = await store.client.cancelHistorySync();
                setStatus(s);
              }}
            >
              Cancel sync
            </button>
          ) : (
            <button
              type="button"
              class="m3-btn m3-btn-filled"
              onClick={async () => {
                const s = await store.client.startHistorySync();
                setStatus(s);
                store.showSnackbar("History sync started");
              }}
            >
              Start history sync
            </button>
          )}
          <button type="button" class="m3-btn m3-btn-text" onClick={onClose}>
            Close
          </button>
        </>
      }
    >
      <p class="t-body-md t-muted" style={{ marginTop: 0 }}>
        Pulls older conversations and messages from your mobile Zalo device into the local desktop cache.
      </p>

      <div
        style={{
          padding: "14px 16px",
          borderRadius: "18px",
          background: "var(--md-surface-container-low)",
          marginBottom: "14px",
        }}
      >
        <div style={{ display: "flex", justifyContent: "space-between", marginBottom: "8px" }}>
          <span class="t-title-sm">Status: {status?.state ?? "Loading…"}</span>
          <span class="t-label-md t-muted">
            {status?.threadsSynced ?? 0} chats · {status?.messagesSynced ?? 0} messages
          </span>
        </div>
        <LinearWavyProgressIndicator progress={status?.progress ?? (status?.state === "done" ? 1 : 0)} />
        {status?.error && (
          <div class="t-body-sm" style={{ color: "var(--md-error)", marginTop: "8px" }}>
            {status.error}
          </div>
        )}
      </div>

      {status?.log && status.log.length > 0 && (
        <pre
          style={{
            margin: 0,
            padding: "12px",
            borderRadius: "14px",
            background: "var(--md-surface-container)",
            fontFamily: "var(--font-mono)",
            fontSize: "12px",
            maxHeight: "200px",
            overflowY: "auto",
            whiteSpace: "pre-wrap",
          }}
        >
          {status.log.join("\n")}
        </pre>
      )}
    </M3Dialog>
  );
}
