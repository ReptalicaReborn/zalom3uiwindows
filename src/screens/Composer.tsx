/**
 * M3E Chat Composer with:
 *  - @mention popup for group members
 *  - / quick replies popup
 *  - Drag-and-drop files & Ctrl+V clipboard image paste
 *  - + Attachment menu (Photo/Video, File, Contact Card, Poll, Stickers, Emoji picker)
 *  - Voice message recorder (MediaRecorder)
 *  - Schedule Send dialog
 *  - LinearWavyProgressIndicator for active uploads
 */
import { useEffect, useRef, useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { LinearWavyProgressIndicator, M3Dialog } from "../components/M3EPrimitives";
import type {
  ChatMessage,
  GroupMember,
  Mention,
  Person,
  QuickReply,
  StickerInfo,
} from "../state/models";
import type { UploadProgressState } from "../state/store";
import { foldForSearch } from "../utils/format";

const EMOJI_GRID = [
  "😀", "😂", "🥹", "😍", "🤩", "😎", "🥳", "🤔",
  "😭", "😡", "🙏", "👍", "👎", "👏", "🔥", "❤️",
  "✨", "🎉", "💯", "🚀", "🍜", "☕", "🧋", "🫡",
];

export interface ComposerProps {
  threadKeyStr: string;
  isGroup: boolean;
  draft: string;
  onDraftChange: (v: string) => void;
  replyTo: ChatMessage | null;
  onClearReply: () => void;
  enterToSend: boolean;
  quickRepliesEnabled: boolean;
  quickReplies: QuickReply[];
  members: GroupMember[];
  friends: Person[];
  recentStickers: StickerInfo[];
  favoriteStickers: StickerInfo[];
  myStickers: StickerInfo[];
  uploadProgress?: UploadProgressState;
  onSendText: (text: string, mentions?: Mention[]) => Promise<void>;
  onUploadFile: (file: File) => Promise<void>;
  onUploadVoice: (blob: Blob, name: string) => Promise<void>;
  onSendSticker: (sticker: StickerInfo) => Promise<void>;
  onSearchStickers: (q: string) => Promise<StickerInfo[]>;
  onSendCard: (userId: string) => Promise<void>;
  onOpenCreatePoll: () => void;
  onScheduleMessage: (text: string, sendAt: number) => Promise<void>;
  onTyping: () => void;
}

export function Composer({
  isGroup,
  draft,
  onDraftChange,
  replyTo,
  onClearReply,
  enterToSend,
  quickRepliesEnabled,
  quickReplies,
  members,
  friends,
  recentStickers,
  favoriteStickers,
  myStickers,
  uploadProgress,
  onSendText,
  onUploadFile,
  onUploadVoice,
  onSendSticker,
  onSearchStickers,
  onSendCard,
  onOpenCreatePoll,
  onScheduleMessage,
  onTyping,
}: ComposerProps) {
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const mediaInputRef = useRef<HTMLInputElement>(null);
  const [popup, setPopup] = useState<null | "attach" | "emoji" | "stickers" | "contact">(null);
  const [stickerTab, setStickerTab] = useState<"search" | "recent" | "fav" | "mine">("search");
  const [stickerQuery, setStickerQuery] = useState("");
  const [stickerResults, setStickerResults] = useState<StickerInfo[]>([]);
  const [recording, setRecording] = useState(false);
  const [recordSecs, setRecordSecs] = useState(0);
  const [showSchedule, setShowSchedule] = useState(false);
  const [scheduleTime, setScheduleTime] = useState("");
  const [dragging, setDragging] = useState(false);
  const [mentions, setMentions] = useState<Mention[]>([]);

  const recorderRef = useRef<MediaRecorder | null>(null);
  const recTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const lastTypingRef = useRef(0);

  // Detect @mention trigger
  const atMatch = isGroup ? /(?:^|\s)@([^\s@]{0,24})$/.exec(draft) : null;
  const filteredMembers = atMatch
    ? members.filter((m) => foldForSearch(m.name).includes(foldForSearch(atMatch[1])))
    : [];

  // Detect /quick-reply trigger
  const slashMatch =
    quickRepliesEnabled && draft.startsWith("/") ? draft.slice(1).trim().toLowerCase() : null;
  const filteredQuickReplies =
    slashMatch !== null
      ? quickReplies.filter(
          (qr) =>
            qr.shortcut.toLowerCase().includes(slashMatch) ||
            qr.text.toLowerCase().includes(slashMatch),
        )
      : [];

  useEffect(() => {
    return () => {
      if (recTimerRef.current) clearInterval(recTimerRef.current);
      recorderRef.current?.stop();
    };
  }, []);

  const triggerSend = async () => {
    const trimmed = draft.trim();
    if (!trimmed) return;
    const validMentions = mentions.filter((m) => m.pos + m.len <= trimmed.length);
    onDraftChange("");
    setMentions([]);
    await onSendText(trimmed, validMentions.length > 0 ? validMentions : undefined);
  };

  const insertMention = (member: GroupMember) => {
    if (!atMatch) return;
    const atPos = draft.lastIndexOf("@");
    const tag = `@${member.name} `;
    const next = draft.slice(0, atPos) + tag;
    setMentions((prev) => [...prev, { uid: member.id, pos: atPos, len: member.name.length + 1 }]);
    onDraftChange(next);
    textareaRef.current?.focus();
  };

  const startVoiceRecord = async () => {
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const rec = new MediaRecorder(stream);
      const chunks: Blob[] = [];
      rec.ondataavailable = (ev) => {
        if (ev.data.size > 0) chunks.push(ev.data);
      };
      rec.onstop = () => {
        stream.getTracks().forEach((t) => t.stop());
        if (chunks.length > 0) {
          const blob = new Blob(chunks, { type: rec.mimeType || "audio/webm" });
          void onUploadVoice(blob, `voice-${Date.now()}.webm`);
        }
      };
      recorderRef.current = rec;
      rec.start();
      setRecording(true);
      setRecordSecs(0);
      recTimerRef.current = setInterval(() => setRecordSecs((s) => s + 1), 1000);
    } catch {
      setRecording(false);
    }
  };

  const stopVoiceRecord = (send: boolean) => {
    if (recTimerRef.current) clearInterval(recTimerRef.current);
    const rec = recorderRef.current;
    recorderRef.current = null;
    if (rec && rec.state !== "inactive") {
      if (!send) rec.onstop = null;
      rec.stop();
    }
    setRecording(false);
  };

  const handlePaste = (e: ClipboardEvent) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of Array.from(items)) {
      if (item.kind === "file") {
        const f = item.getAsFile();
        if (f) {
          e.preventDefault();
          void onUploadFile(f);
        }
      }
    }
  };

  const handleSearchStickers = async (q: string) => {
    setStickerQuery(q);
    if (!q.trim()) {
      setStickerResults([]);
      return;
    }
    const res = await onSearchStickers(q).catch(() => []);
    setStickerResults(res);
  };

  const activeStickerList =
    stickerTab === "recent"
      ? recentStickers
      : stickerTab === "fav"
        ? favoriteStickers
        : stickerTab === "mine"
          ? myStickers
          : stickerResults;

  return (
    <div
      class="composer-shell"
      onDragOver={(e) => {
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => {
        e.preventDefault();
        setDragging(false);
        const files = e.dataTransfer?.files;
        if (files) {
          for (const f of Array.from(files)) void onUploadFile(f);
        }
      }}
    >
      {dragging && (
        <div
          style={{
            position: "absolute",
            inset: "4px",
            borderRadius: "20px",
            border: "2px dashed var(--md-primary)",
            background: "color-mix(in srgb, var(--md-primary-container) 82%, transparent)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            zIndex: 40,
            fontWeight: 600,
          }}
        >
          Drop files to send
        </div>
      )}

      {/* Upload wavy progress */}
      {uploadProgress && uploadProgress.total > 0 && (
        <div style={{ marginBottom: "8px" }}>
          <div class="t-label-sm t-muted" style={{ marginBottom: "4px" }}>
            Uploading… {Math.round((uploadProgress.sent / uploadProgress.total) * 100)}%
          </div>
          <LinearWavyProgressIndicator progress={uploadProgress.sent / uploadProgress.total} />
        </div>
      )}

      {/* Reply quote preview */}
      {replyTo && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            padding: "8px 12px",
            marginBottom: "8px",
            borderRadius: "14px",
            background: "var(--md-surface-container)",
            borderLeft: "3px solid var(--md-primary)",
          }}
        >
          <div style={{ minWidth: 0 }}>
            <div class="t-label-md" style={{ color: "var(--md-primary)", fontWeight: 700 }}>
              Replying to {replyTo.isSelf ? "yourself" : replyTo.fromName || "Message"}
            </div>
            <div class="t-body-sm t-muted" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {replyTo.text || replyTo.attachment?.title || "Attachment"}
            </div>
          </div>
          <button type="button" class="m3-icon-btn" onClick={onClearReply} aria-label="Cancel reply">
            <Icon name="close" size={18} />
          </button>
        </div>
      )}

      {/* @Mention autocomplete popup */}
      {filteredMembers.length > 0 && (
        <div class="composer-popup">
          <div class="t-label-sm t-muted" style={{ padding: "4px 8px" }}>
            Mention member
          </div>
          {filteredMembers.slice(0, 8).map((m) => (
            <button
              key={m.id}
              type="button"
              class="context-menu-item"
              onClick={() => insertMention(m)}
            >
              <Icon name="person" size={18} />
              <span>{m.name}</span>
            </button>
          ))}
        </div>
      )}

      {/* /Quick replies popup */}
      {filteredQuickReplies.length > 0 && (
        <div class="composer-popup">
          <div class="t-label-sm t-muted" style={{ padding: "4px 8px" }}>
            Quick replies
          </div>
          {filteredQuickReplies.map((qr) => (
            <button
              key={qr.id}
              type="button"
              class="context-menu-item"
              onClick={() => {
                onDraftChange(qr.text);
                textareaRef.current?.focus();
              }}
            >
              <span class="t-label-md" style={{ color: "var(--md-primary)", fontWeight: 700 }}>
                /{qr.shortcut}
              </span>
              <span class="t-body-sm t-muted" style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                {qr.text}
              </span>
            </button>
          ))}
        </div>
      )}

      {/* Attachment menu popup */}
      {popup === "attach" && (
        <div class="composer-popup" style={{ maxWidth: "340px" }}>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "6px" }}>
            <button
              type="button"
              class="context-menu-item"
              onClick={() => {
                setPopup(null);
                mediaInputRef.current?.click();
              }}
            >
              <Icon name="photo" size={20} color="var(--md-primary)" />
              Photo / Video
            </button>
            <button
              type="button"
              class="context-menu-item"
              onClick={() => {
                setPopup(null);
                fileInputRef.current?.click();
              }}
            >
              <Icon name="file" size={20} color="var(--md-primary)" />
              File
            </button>
            <button
              type="button"
              class="context-menu-item"
              onClick={() => setPopup("contact")}
            >
              <Icon name="contacts" size={20} color="var(--md-primary)" />
              Contact Card
            </button>
            {isGroup && (
              <button
                type="button"
                class="context-menu-item"
                onClick={() => {
                  setPopup(null);
                  onOpenCreatePoll();
                }}
              >
                <Icon name="poll" size={20} color="var(--md-primary)" />
                Create Poll
              </button>
            )}
            <button
              type="button"
              class="context-menu-item"
              onClick={() => setPopup("stickers")}
            >
              <Icon name="sticker" size={20} color="var(--md-primary)" />
              Stickers
            </button>
            <button
              type="button"
              class="context-menu-item"
              onClick={() => {
                setPopup(null);
                const defDate = new Date(Date.now() + 30 * 60_000);
                setScheduleTime(defDate.toISOString().slice(0, 16));
                setShowSchedule(true);
              }}
            >
              <Icon name="schedule" size={20} color="var(--md-primary)" />
              Schedule Send
            </button>
          </div>
        </div>
      )}

      {/* Emoji picker popup */}
      {popup === "emoji" && (
        <div class="composer-popup" style={{ maxWidth: "340px" }}>
          <div style={{ display: "grid", gridTemplateColumns: "repeat(8, 1fr)", gap: "4px" }}>
            {EMOJI_GRID.map((em) => (
              <button
                key={em}
                type="button"
                class="m3-icon-btn"
                style={{ fontSize: "20px" }}
                onClick={() => {
                  onDraftChange(draft + em);
                  textareaRef.current?.focus();
                }}
              >
                {em}
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Sticker picker popup */}
      {popup === "stickers" && (
        <div class="composer-popup" style={{ maxWidth: "380px" }}>
          <div style={{ display: "flex", gap: "6px", marginBottom: "8px" }}>
            {(["search", "recent", "fav", "mine"] as const).map((t) => (
              <button
                key={t}
                type="button"
                class={`m3-chip${stickerTab === t ? " selected" : ""}`}
                onClick={() => setStickerTab(t)}
              >
                {t === "search" ? "Search" : t === "recent" ? "Recent" : t === "fav" ? "Favorites" : "My Stickers"}
              </button>
            ))}
          </div>
          {stickerTab === "search" && (
            <input
              type="text"
              class="m3-input"
              placeholder="Search stickers (e.g. hi, love, cat)…"
              value={stickerQuery}
              onInput={(e) => void handleSearchStickers((e.target as HTMLInputElement).value)}
              style={{ marginBottom: "8px" }}
            />
          )}
          <div style={{ display: "grid", gridTemplateColumns: "repeat(4, 1fr)", gap: "8px" }}>
            {activeStickerList.map((st) => (
              <button
                key={st.id}
                type="button"
                style={{
                  border: "1px solid var(--md-outline-variant)",
                  borderRadius: "14px",
                  padding: "8px",
                  background: "var(--md-surface)",
                  cursor: "pointer",
                  height: "68px",
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "center",
                }}
                onClick={() => {
                  void onSendSticker(st);
                  setPopup(null);
                }}
              >
                {st.url ? (
                  <img src={st.url} alt="" style={{ maxWidth: "100%", maxHeight: "100%" }} />
                ) : (
                  <span class="t-label-md">#{st.id}</span>
                )}
              </button>
            ))}
            {activeStickerList.length === 0 && (
              <div class="t-body-sm t-muted" style={{ gridColumn: "1 / -1", padding: "12px", textAlign: "center" }}>
                {stickerTab === "search" ? "Type a keyword to search Zalo stickers" : "No stickers here yet"}
              </div>
            )}
          </div>
        </div>
      )}

      {/* Contact card picker popup */}
      {popup === "contact" && (
        <div class="composer-popup" style={{ maxWidth: "340px" }}>
          <div class="t-title-sm" style={{ padding: "4px 8px 8px" }}>
            Share contact card
          </div>
          {friends.map((f) => (
            <button
              key={f.id}
              type="button"
              class="context-menu-item"
              onClick={() => {
                void onSendCard(f.id);
                setPopup(null);
              }}
            >
              <Icon name="person" size={18} />
              <span>{f.name}</span>
            </button>
          ))}
        </div>
      )}

      {/* Hidden file inputs */}
      <input
        ref={mediaInputRef}
        type="file"
        accept="image/*,video/*"
        multiple
        style={{ display: "none" }}
        onChange={(e) => {
          const files = (e.target as HTMLInputElement).files;
          if (files) for (const f of Array.from(files)) void onUploadFile(f);
          (e.target as HTMLInputElement).value = "";
        }}
      />
      <input
        ref={fileInputRef}
        type="file"
        multiple
        style={{ display: "none" }}
        onChange={(e) => {
          const files = (e.target as HTMLInputElement).files;
          if (files) for (const f of Array.from(files)) void onUploadFile(f);
          (e.target as HTMLInputElement).value = "";
        }}
      />

      {/* Main Composer Input Pill */}
      {recording ? (
        <div class="composer-bar" style={{ padding: "8px 14px", alignItems: "center" }}>
          <span
            style={{
              width: "10px",
              height: "10px",
              borderRadius: "50%",
              background: "var(--md-error)",
              flexShrink: 0,
            }}
          />
          <span class="t-body-md t-tabular" style={{ flex: 1 }}>
            Recording voice message… {Math.floor(recordSecs / 60)}:
            {String(recordSecs % 60).padStart(2, "0")}
          </span>
          <button type="button" class="m3-btn m3-btn-text" onClick={() => stopVoiceRecord(false)}>
            Cancel
          </button>
          <button type="button" class="m3-btn m3-btn-filled" onClick={() => stopVoiceRecord(true)}>
            <Icon name="send" size={16} />
            Send
          </button>
        </div>
      ) : (
        <div class="composer-bar">
          <button
            type="button"
            class={`m3-icon-btn${popup === "attach" ? " active" : ""}`}
            title="Attach"
            aria-label="Attach"
            onClick={() => setPopup((p) => (p === "attach" ? null : "attach"))}
          >
            <Icon name="add" size={22} />
          </button>

          <textarea
            ref={textareaRef}
            class="composer-input"
            rows={1}
            placeholder="Message… (type / for quick replies)"
            value={draft}
            onPaste={handlePaste}
            onInput={(e) => {
              const val = (e.target as HTMLTextAreaElement).value;
              onDraftChange(val);
              const now = Date.now();
              if (now - lastTypingRef.current > 3500) {
                lastTypingRef.current = now;
                onTyping();
              }
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && enterToSend) {
                e.preventDefault();
                void triggerSend();
              }
            }}
          />

          <button
            type="button"
            class={`m3-icon-btn${popup === "stickers" ? " active" : ""}`}
            title="Stickers"
            aria-label="Stickers"
            onClick={() => setPopup((p) => (p === "stickers" ? null : "stickers"))}
          >
            <Icon name="sticker" size={20} />
          </button>

          <button
            type="button"
            class={`m3-icon-btn${popup === "emoji" ? " active" : ""}`}
            title="Emoji"
            aria-label="Emoji"
            onClick={() => setPopup((p) => (p === "emoji" ? null : "emoji"))}
          >
            <Icon name="emoji" size={20} />
          </button>

          {draft.trim() ? (
            <button
              type="button"
              class="m3-icon-btn"
              style={{
                background: "var(--md-primary)",
                color: "var(--md-on-primary)",
              }}
              title="Send message"
              aria-label="Send message"
              onClick={() => void triggerSend()}
            >
              <Icon name="send" size={18} />
            </button>
          ) : (
            <button
              type="button"
              class="m3-icon-btn"
              title="Record voice message"
              aria-label="Record voice message"
              onClick={() => void startVoiceRecord()}
            >
              <Icon name="mic" size={20} />
            </button>
          )}
        </div>
      )}

      {/* Schedule Send Dialog */}
      {showSchedule && (
        <M3Dialog
          title="Schedule message"
          onClose={() => setShowSchedule(false)}
          actions={
            <>
              <button type="button" class="m3-btn m3-btn-text" onClick={() => setShowSchedule(false)}>
                Cancel
              </button>
              <button
                type="button"
                class="m3-btn m3-btn-filled"
                disabled={!draft.trim() || !scheduleTime}
                onClick={async () => {
                  const ts = new Date(scheduleTime).getTime();
                  if (!Number.isFinite(ts)) return;
                  await onScheduleMessage(draft.trim(), ts);
                  onDraftChange("");
                  setShowSchedule(false);
                }}
              >
                Schedule
              </button>
            </>
          }
        >
          <div style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
            <label class="t-label-md t-muted">Message text</label>
            <textarea
              class="m3-input"
              rows={3}
              value={draft}
              onInput={(e) => onDraftChange((e.target as HTMLTextAreaElement).value)}
              placeholder="Write the message to send later…"
            />
            <label class="t-label-md t-muted">Send date & time</label>
            <input
              type="datetime-local"
              class="m3-input"
              value={scheduleTime}
              onInput={(e) => setScheduleTime((e.target as HTMLInputElement).value)}
            />
          </div>
        </M3Dialog>
      )}
    </div>
  );
}
