/**
 * SavedMessagesModal: bookmarked messages with jump-to-chat, copy, and remove.
 */
import { Icon } from "../components/Icons";
import { M3Dialog } from "../components/M3EPrimitives";
import type { AppStore, StoreState } from "../state/store";
import { formatThreadTime } from "../utils/format";

export function SavedMessagesModal({
  store,
  state,
  onClose,
}: {
  store: AppStore;
  state: StoreState;
  onClose: () => void;
}) {
  const items = state.settings.savedMessages;
  return (
    <M3Dialog title={`Saved Messages (${items.length})`} wide onClose={onClose}>
      {items.length === 0 ? (
        <div class="t-body-md t-muted" style={{ textAlign: "center", padding: "32px" }}>
          Bookmark important messages from any chat and they will show up here.
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
          {items.map((item) => (
            <div
              key={item.id}
              style={{
                padding: "12px 14px",
                borderRadius: "18px",
                background: "var(--md-surface-container-low)",
              }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: "4px" }}>
                <span class="t-title-sm">
                  {item.threadName} · <span class="t-muted">{item.fromName}</span>
                </span>
                <span class="t-label-sm t-muted">{formatThreadTime(item.ts)}</span>
              </div>
              <div class="t-body-md" style={{ userSelect: "text", marginBottom: "8px" }}>
                {item.text}
              </div>
              <div style={{ display: "flex", gap: "8px" }}>
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  style={{ padding: "5px 12px", fontSize: "12.5px" }}
                  onClick={() => {
                    void store.openThread({ kind: item.threadKind, id: item.threadId });
                    onClose();
                  }}
                >
                  Open chat
                </button>
                <button
                  type="button"
                  class="m3-btn m3-btn-text"
                  style={{ padding: "5px 10px", fontSize: "12.5px" }}
                  onClick={() => {
                    void navigator.clipboard?.writeText(item.text);
                    store.showSnackbar("Copied");
                  }}
                >
                  <Icon name="copy" size={14} /> Copy
                </button>
                <button
                  type="button"
                  class="m3-btn m3-btn-text"
                  style={{ padding: "5px 10px", fontSize: "12.5px", color: "var(--md-error)" }}
                  onClick={() => void store.removeSavedMessage(item.id)}
                >
                  Remove
                </button>
              </div>
            </div>
          ))}
        </div>
      )}
    </M3Dialog>
  );
}
