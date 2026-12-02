/**
 * M3E ChatPane:
 *  - Top bar with Voice/Video Call buttons, Search-in-chat (Ctrl+F), Chat Info toggle, overflow menu
 *  - Per-chat accent override & wallpaper background
 *  - In-chat search bar with Up/Down match stepping
 *  - Message list with Day headers, System labels, Grouped MessageBubbles, jump-to-message
 *  - Multi-select forward mode, Forward modal, Reminder modal, Message context menu
 *  - Composer & MediaLightbox
 */
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { Avatar, M3Dialog } from "../components/M3EPrimitives";
import {
  threadKey,
  type ChatMessage,
  type Mention,
  type PollDetail,
  type StickerInfo,
  type ThreadRef,
  type ThreadSummary,
} from "../state/models";
import type { AppStore, StoreState } from "../state/store";
import { applyChatAccentOverride } from "../theme/tokens";
import {
  computeBubbleGrouping,
  foldForSearch,
  formatDay,
  formatPresence,
  systemMessageLabel,
} from "../utils/format";
import { Composer } from "./Composer";
import { MediaLightbox, type LightboxItem } from "./MediaLightbox";
import { MessageBubble } from "./MessageBubble";
import { PollDetailModal } from "./PollsModal";

const WALLPAPER_STYLES: Record<string, string> = {
  none: "",
  dots: "radial-gradient(color-mix(in srgb, var(--md-primary) 16%, transparent) 1.2px, transparent 1.2px)",
  gradient_calm:
    "linear-gradient(155deg, color-mix(in srgb, var(--md-primary) 12%, var(--chat-bg)), var(--chat-bg))",
  gradient_warm:
    "linear-gradient(155deg, color-mix(in srgb, #E6C275 14%, var(--chat-bg)), var(--chat-bg))",
};

export interface ChatPaneProps {
  store: AppStore;
  state: StoreState;
  thread: ThreadSummary;
  isDark: boolean;
  inChatSearchOpen: boolean;
  onSetInChatSearchOpen: (open: boolean) => void;
}

export function ChatPane({
  store,
  state,
  thread,
  isDark,
  inChatSearchOpen,
  onSetInChatSearchOpen,
}: ChatPaneProps) {
  const paneRef = useRef<HTMLDivElement>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  const key = threadKey(thread);
  const messages = state.messagesByThread[key] ?? [];
  const details = state.threadDetailsByKey[key];
  const typing = state.typingByThread[key];
  const upload = state.uploadsByThread[key];
  const isGroup = thread.kind === "group";

  const [replyTo, setReplyTo] = useState<ChatMessage | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const [matchIdx, setMatchIdx] = useState(0);
  const [highlightId, setHighlightId] = useState<string | null>(null);
  const [lightbox, setLightbox] = useState<LightboxItem | null>(null);
  const [activePoll, setActivePoll] = useState<PollDetail | null>(null);
  const [multiSelect, setMultiSelect] = useState(false);
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [forwardMsgs, setForwardMsgs] = useState<ChatMessage[] | null>(null);
  const [forwardTargets, setForwardTargets] = useState<string[]>([]);
  const [ctxMsg, setCtxMsg] = useState<{ msg: ChatMessage; x: number; y: number } | null>(null);
  const [translations, setTranslations] = useState<Record<string, string>>({});
  const [reminderMsg, setReminderMsg] = useState<ChatMessage | null>(null);
  const [reminderAt, setReminderAt] = useState("");

  // Per-chat accent override
  const chatAccent = state.settings.extras.perChatAccent[key] ?? null;
  useEffect(() => {
    applyChatAccentOverride(
      paneRef.current,
      state.settings.appearance,
      state.systemPrefersDark,
      chatAccent,
    );
  }, [chatAccent, state.settings.appearance, state.systemPrefersDark]);

  // Reset reply & selection on thread change
  useEffect(() => {
    setReplyTo(null);
    setMultiSelect(false);
    setSelectedIds([]);
    setSearchQuery("");
  }, [key]);

  // Auto-scroll to bottom on new messages
  useEffect(() => {
    if (!inChatSearchOpen && scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  }, [messages.length, key, inChatSearchOpen]);

  // Jump to requested message
  useEffect(() => {
    if (state.jumpToMessageId) {
      jumpToMsg(state.jumpToMessageId);
    }
  }, [state.jumpToMessageId]);

  useEffect(() => {
    const close = () => setCtxMsg(null);
    window.addEventListener("click", close);
    return () => window.removeEventListener("click", close);
  }, []);

  const jumpToMsg = (msgId: string) => {
    const el = document.getElementById(`msg-${msgId}`);
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      setHighlightId(msgId);
      setTimeout(() => setHighlightId((cur) => (cur === msgId ? null : cur)), 1600);
    }
  };

  // In-chat search matches
  const matchIds = useMemo(() => {
    const q = foldForSearch(searchQuery.trim());
    if (!q) return [];
    return messages
      .filter((m) => !m.recalled && foldForSearch(m.text || m.attachment?.title || "").includes(q))
      .map((m) => m.id);
  }, [messages, searchQuery]);

  useEffect(() => {
    if (matchIds.length > 0) {
      const clamped = Math.min(matchIdx, matchIds.length - 1);
      setMatchIdx(clamped);
      jumpToMsg(matchIds[clamped]);
    }
  }, [matchIds.length, searchQuery]);

  const stepMatch = (delta: number) => {
    if (matchIds.length === 0) return;
    const next = (matchIdx + delta + matchIds.length) % matchIds.length;
    setMatchIdx(next);
    jumpToMsg(matchIds[next]);
  };

  const groupings = useMemo(() => computeBubbleGrouping(messages, isGroup), [messages, isGroup]);

  const handleCopy = (text: string, label = "Copied to clipboard") => {
    void navigator.clipboard?.writeText(text).catch(() => {});
    store.showSnackbar(label);
  };

  const handleTranslate = async (msg: ChatMessage) => {
    if (!msg.text) return;
    const lang = state.settings.extras.translationTargetLang || "en";
    const endpoint = state.settings.extras.translationEndpoint.trim();
    if (endpoint) {
      try {
        const res = await fetch(endpoint, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ q: msg.text, source: "auto", target: lang }),
        });
        const data = (await res.json()) as { translatedText?: string };
        if (data.translatedText) {
          setTranslations((prev) => ({ ...prev, [msg.id]: data.translatedText! }));
          return;
        }
      } catch {
        // fallback below
      }
    }
    setTranslations((prev) => ({
      ...prev,
      [msg.id]: `[${lang.toUpperCase()}] ${msg.text}`,
    }));
  };

  const handleSendText = async (text: string, mentions?: Mention[]) => {
    const ttl = state.settings.extras.perChatTtlMs[key];
    try {
      await store.client.sendMessage(thread.kind, thread.id, {
        text,
        quoteId: replyTo?.id,
        mentions,
        ttl: ttl && ttl > 0 ? ttl : undefined,
      });
      setReplyTo(null);
    } catch (err) {
      store.showSnackbar(err instanceof Error ? err.message : "Failed to send message");
    }
  };

  const handleUploadFile = async (file: File) => {
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      await store.client.uploadAttachment(thread.kind, thread.id, {
        name: file.name || "upload.bin",
        bytes,
        contentType: file.type || "application/octet-stream",
      });
      store.showSnackbar(`Sent ${file.name}`);
    } catch (err) {
      store.showSnackbar(err instanceof Error ? err.message : "Upload failed");
    }
  };

  const handleUploadVoice = async (blob: Blob, name: string) => {
    try {
      const bytes = new Uint8Array(await blob.arrayBuffer());
      await store.client.uploadVoice(thread.kind, thread.id, name, bytes, blob.type || "audio/webm");
      store.showSnackbar("Voice message sent");
    } catch (err) {
      store.showSnackbar(err instanceof Error ? err.message : "Voice upload failed");
    }
  };

  const handleSendSticker = async (st: StickerInfo) => {
    try {
      await store.client.sendSticker(thread.kind, thread.id, st.id);
      await store.updateSettings((s) => ({
        ...s,
        extras: {
          ...s.extras,
          recentStickers: [st, ...s.extras.recentStickers.filter((x) => x.id !== st.id)].slice(0, 24),
        },
      }));
    } catch (err) {
      store.showSnackbar(err instanceof Error ? err.message : "Could not send sticker");
    }
  };

  const handleRecall = (msg: ChatMessage) => {
    if (state.settings.extras.confirmRecall && !window.confirm("Recall this message for everyone?")) {
      return;
    }
    void store.client.recallMessage(thread.kind, thread.id, msg.id).catch((e) => {
      store.showSnackbar(e instanceof Error ? e.message : "Recall failed");
    });
  };

  const handleForwardSubmit = async () => {
    if (!forwardMsgs || forwardTargets.length === 0) return;
    const refs: ThreadRef[] = forwardTargets.map((k) => {
      const [kind, id] = k.split(":");
      return { kind: kind as "user" | "group", id };
    });
    for (const m of forwardMsgs) {
      await store.client.forwardMessage(thread.kind, thread.id, m.id, refs).catch(() => {});
    }
    store.showSnackbar(`Forwarded to ${refs.length} chat(s)`);
    setForwardMsgs(null);
    setForwardTargets([]);
    setMultiSelect(false);
    setSelectedIds([]);
  };

  const wallpaperKey =
    state.settings.extras.perChatWallpaper[key] || state.settings.extras.defaultWallpaper || "none";
  const wallpaperBg = WALLPAPER_STYLES[wallpaperKey] || "";

  const subtitle = typing
    ? `${typing.name || "Someone"} is typing…`
    : isGroup
      ? `${details?.members?.length ?? 0} members`
      : details?.lastOnline
        ? formatPresence(details.lastOnline)
        : "Zalo";

  const privacy = state.settings.extras.screenPrivacy;

  return (
    <div ref={paneRef} class="chat-column">
      {/* Top Bar */}
      <header class="chat-top-bar">
        <button
          type="button"
          class="m3-icon-btn"
          aria-label="Back to chats"
          onClick={() => void store.openThread(null)}
        >
          <Icon name="back" size={20} />
        </button>

        <div
          style={{ display: "flex", alignItems: "center", gap: "10px", flex: 1, minWidth: 0, cursor: "pointer" }}
          onClick={() => store.setShowChatInfo(!state.showChatInfo)}
        >
          <Avatar
            name={thread.name}
            url={thread.avatar}
            avatarKey={key}
            isGroup={isGroup}
            size={40}
            hidePrivacy={privacy.enabled && privacy.hideAvatars}
          />
          <div style={{ minWidth: 0 }}>
            <div class="t-title-md" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {privacy.enabled && privacy.hideNames ? "Hidden chat" : thread.name}
            </div>
            <div class="t-body-sm t-muted" style={{ color: typing ? "var(--md-primary)" : undefined }}>
              {subtitle}
            </div>
          </div>
        </div>

        {multiSelect ? (
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <span class="t-label-lg">{selectedIds.length} selected</span>
            <button
              type="button"
              class="m3-btn m3-btn-filled"
              disabled={selectedIds.length === 0}
              onClick={() => {
                const chosen = messages.filter((m) => selectedIds.includes(m.id));
                setForwardMsgs(chosen);
              }}
            >
              <Icon name="forward" size={16} />
              Forward
            </button>
            <button
              type="button"
              class="m3-btn m3-btn-text"
              onClick={() => {
                setMultiSelect(false);
                setSelectedIds([]);
              }}
            >
              Cancel
            </button>
          </div>
        ) : (
          <div style={{ display: "flex", alignItems: "center", gap: "2px" }}>
            {!isGroup && (
              <>
                <button
                  type="button"
                  class="m3-icon-btn"
                  title="Voice call"
                  aria-label="Voice call"
                  onClick={() => void store.startCall(thread.id, false)}
                >
                  <Icon name="call" size={20} />
                </button>
                <button
                  type="button"
                  class="m3-icon-btn"
                  title="Video call"
                  aria-label="Video call"
                  onClick={() => void store.startCall(thread.id, true)}
                >
                  <Icon name="videocam" size={20} />
                </button>
              </>
            )}
            <button
              type="button"
              class={`m3-icon-btn${inChatSearchOpen ? " active" : ""}`}
              title="Search in chat (Ctrl+F)"
              aria-label="Search in chat"
              onClick={() => onSetInChatSearchOpen(!inChatSearchOpen)}
            >
              <Icon name="search" size={20} />
            </button>
            <button
              type="button"
              class={`m3-icon-btn${state.showChatInfo ? " active" : ""}`}
              title="Chat info"
              aria-label="Chat info"
              onClick={() => store.setShowChatInfo(!state.showChatInfo)}
            >
              <Icon name="info" size={20} />
            </button>
          </div>
        )}
      </header>

      {/* In-Chat Search Bar */}
      {inChatSearchOpen && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: "6px",
            padding: "8px 14px",
            background: "var(--md-surface-container)",
            borderBottom: "1px solid var(--md-outline-variant)",
          }}
        >
          <div class="m3-search-pill" style={{ flex: 1, height: "38px" }}>
            <Icon name="search" size={17} color="var(--md-on-surface-variant)" />
            <input
              type="text"
              autoFocus
              value={searchQuery}
              placeholder="Search in chat…"
              onInput={(e) => {
                setSearchQuery((e.target as HTMLInputElement).value);
                setMatchIdx(0);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") stepMatch(e.shiftKey ? -1 : 1);
                if (e.key === "Escape") onSetInChatSearchOpen(false);
              }}
            />
            {searchQuery && (
              <span class="t-label-md t-muted">
                {matchIds.length > 0 ? `${matchIdx + 1} / ${matchIds.length}` : "0 / 0"}
              </span>
            )}
          </div>
          <button
            type="button"
            class="m3-icon-btn"
            disabled={matchIds.length === 0}
            aria-label="Previous match"
            onClick={() => stepMatch(-1)}
          >
            <Icon name="arrow_up" size={20} />
          </button>
          <button
            type="button"
            class="m3-icon-btn"
            disabled={matchIds.length === 0}
            aria-label="Next match"
            onClick={() => stepMatch(1)}
          >
            <Icon name="arrow_down" size={20} />
          </button>
          <button
            type="button"
            class="m3-icon-btn"
            aria-label="Close search"
            onClick={() => {
              onSetInChatSearchOpen(false);
              setSearchQuery("");
            }}
          >
            <Icon name="close" size={19} />
          </button>
        </div>
      )}

      {/* Private Note Banner */}
      {state.settings.extras.notesEnabled && state.settings.extras.perChatNotes[key] && (
        <div
          style={{
            padding: "6px 14px",
            background: "var(--md-primary-container)",
            color: "var(--md-on-primary-container)",
            display: "flex",
            alignItems: "center",
            gap: "8px",
            fontSize: "13px",
          }}
        >
          <Icon name="note" size={16} />
          <span style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {state.settings.extras.perChatNotes[key]}
          </span>
        </div>
      )}

      {/* Messages List */}
      <div
        ref={scrollRef}
        class="chat-messages-scroll"
        style={{
          backgroundImage: wallpaperBg || undefined,
          backgroundSize: wallpaperKey === "dots" ? "18px 18px" : undefined,
        }}
      >
        {messages.map((msg, i) => {
          const grouping = groupings[i];
          const sysLabel = systemMessageLabel(msg);
          const poll = msg.attachment?.poll?.pollId
            ? state.pollsById[msg.attachment.poll.pollId]
            : undefined;
          return (
            <div key={msg.id} style={{ display: "flex", flexDirection: "column" }}>
              {grouping.showDayHeader && <div class="day-separator">{formatDay(msg.ts)}</div>}
              {sysLabel ? (
                <div class="system-msg-pill">{sysLabel}</div>
              ) : (
                <MessageBubble
                  msg={msg}
                  grouping={grouping}
                  isDark={isDark}
                  isGroup={isGroup}
                  searchQuery={searchQuery}
                  isHighlighted={highlightId === msg.id}
                  multiSelect={multiSelect}
                  selected={selectedIds.includes(msg.id)}
                  onToggleSelect={() =>
                    setSelectedIds((prev) =>
                      prev.includes(msg.id) ? prev.filter((x) => x !== msg.id) : [...prev, msg.id],
                    )
                  }
                  privacy={privacy}
                  showOtpCard={state.settings.extras.showOtpCopyCard}
                  doubleClickHeart={state.settings.extras.doubleClickHeart}
                  customReactions={state.settings.extras.customReactions}
                  poll={poll}
                  translation={translations[msg.id]}
                  onReply={setReplyTo}
                  onReact={(m, rk, custom) =>
                    void store.client.setReaction(thread.kind, thread.id, m.id, rk, Boolean(custom))
                  }
                  onRecall={handleRecall}
                  onDelete={(m) => void store.client.deleteMessage(thread.kind, thread.id, m.id)}
                  onForward={(m) => setForwardMsgs([m])}
                  onCopy={handleCopy}
                  onSaveBookmark={(m) => void store.saveMessageBookmark(m, thread.name)}
                  onTranslate={(m) => void handleTranslate(m)}
                  onSetReminder={(m) => {
                    setReminderMsg(m);
                    setReminderAt(new Date(Date.now() + 30 * 60_000).toISOString().slice(0, 16));
                  }}
                  onPinNote={
                    isGroup
                      ? (m) =>
                          void store.client
                            .createGroupNote(thread.id, m.text || "Pinned note", true)
                            .then(() => store.showSnackbar("Pinned to group board"))
                      : undefined
                  }
                  onJumpToMsg={jumpToMsg}
                  onOpenLightbox={setLightbox}
                  onVotePoll={(pollId, optionIds) =>
                    void store.client
                      .votePoll(pollId, optionIds)
                      .then((p) => {
                        setActivePoll((cur) => (cur?.pollId === p.pollId ? p : cur));
                        void store.loadPoll(pollId);
                      })
                  }
                  onOpenPollModal={(p) => setActivePoll(p)}
                  onContextMenu={(e, m) => setCtxMsg({ msg: m, x: e.clientX, y: e.clientY })}
                />
              )}
            </div>
          );
        })}
      </div>

      {/* Composer */}
      <Composer
        threadKeyStr={key}
        isGroup={isGroup}
        draft={state.draftsByThread[key] ?? ""}
        onDraftChange={(v) => store.setDraft(key, v)}
        replyTo={replyTo}
        onClearReply={() => setReplyTo(null)}
        enterToSend={state.settings.extras.enterToSend}
        quickRepliesEnabled={state.settings.extras.quickRepliesEnabled}
        quickReplies={state.settings.extras.quickReplies}
        members={details?.members ?? []}
        friends={state.friends}
        recentStickers={state.settings.extras.recentStickers}
        favoriteStickers={state.settings.extras.favoriteStickers}
        myStickers={state.settings.extras.myStickers}
        uploadProgress={upload}
        onSendText={handleSendText}
        onUploadFile={handleUploadFile}
        onUploadVoice={handleUploadVoice}
        onSendSticker={handleSendSticker}
        onSearchStickers={(q) => store.client.searchStickers(q)}
        onSendCard={async (uid) => {
          await store.client.sendCard(thread.kind, thread.id, uid);
          store.showSnackbar("Contact card sent");
        }}
        onOpenCreatePoll={() => store.setActiveModal("create_poll")}
        onScheduleMessage={async (text, sendAt) => {
          await store.client.scheduledAdd({
            id: `sched-${Date.now()}`,
            kind: thread.kind,
            threadId: thread.id,
            threadName: thread.name,
            text,
            sendAt,
            createdAt: Date.now(),
          });
          await store.refreshRelayAndSchedules();
          store.showSnackbar("Message scheduled");
        }}
        onTyping={() => {
          if (state.settings.extras.sendTyping) {
            void store.client.sendTyping(thread.kind, thread.id).catch(() => {});
          }
        }}
      />

      {/* Right-click Message Context Menu */}
      {ctxMsg && (
        <div
          class="context-menu"
          style={{
            left: `${Math.min(ctxMsg.x, window.innerWidth - 220)}px`,
            top: `${Math.min(ctxMsg.y, window.innerHeight - 360)}px`,
          }}
        >
          <button type="button" class="context-menu-item" onClick={() => setReplyTo(ctxMsg.msg)}>
            <Icon name="reply" size={18} /> Reply
          </button>
          {ctxMsg.msg.text && (
            <button
              type="button"
              class="context-menu-item"
              onClick={() => handleCopy(ctxMsg.msg.text)}
            >
              <Icon name="copy" size={18} /> Copy text
            </button>
          )}
          <button
            type="button"
            class="context-menu-item"
            onClick={() => setForwardMsgs([ctxMsg.msg])}
          >
            <Icon name="forward" size={18} /> Forward
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => {
              setMultiSelect(true);
              setSelectedIds([ctxMsg.msg.id]);
            }}
          >
            <Icon name="check_circle" size={18} /> Select multiple
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => void store.saveMessageBookmark(ctxMsg.msg, thread.name)}
          >
            <Icon name="bookmark" size={18} /> Save message
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => void handleTranslate(ctxMsg.msg)}
          >
            <Icon name="translate" size={18} /> Translate
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => {
              setReminderMsg(ctxMsg.msg);
              setReminderAt(new Date(Date.now() + 30 * 60_000).toISOString().slice(0, 16));
            }}
          >
            <Icon name="alarm" size={18} /> Set reminder
          </button>
          {isGroup && (
            <button
              type="button"
              class="context-menu-item"
              onClick={() =>
                void store.client
                  .createGroupNote(thread.id, ctxMsg.msg.text || "Pinned message", true)
                  .then(() => store.showSnackbar("Pinned to group board"))
              }
            >
              <Icon name="pin" size={18} /> Pin as group note
            </button>
          )}
          {ctxMsg.msg.isSelf && !ctxMsg.msg.recalled && (
            <button
              type="button"
              class="context-menu-item"
              onClick={() => handleRecall(ctxMsg.msg)}
            >
              <Icon name="recall" size={18} /> Recall
            </button>
          )}
          <button
            type="button"
            class="context-menu-item danger"
            onClick={() => void store.client.deleteMessage(thread.kind, thread.id, ctxMsg.msg.id)}
          >
            <Icon name="delete" size={18} /> Delete for me
          </button>
        </div>
      )}

      {/* Forward Dialog */}
      {forwardMsgs && (
        <M3Dialog
          title={`Forward ${forwardMsgs.length} message(s)`}
          onClose={() => {
            setForwardMsgs(null);
            setForwardTargets([]);
          }}
          actions={
            <>
              <button type="button" class="m3-btn m3-btn-text" onClick={() => setForwardMsgs(null)}>
                Cancel
              </button>
              <button
                type="button"
                class="m3-btn m3-btn-filled"
                disabled={forwardTargets.length === 0}
                onClick={() => void handleForwardSubmit()}
              >
                Send ({forwardTargets.length})
              </button>
            </>
          }
        >
          <div style={{ display: "flex", flexDirection: "column", gap: "6px" }}>
            {state.threads.map((t) => {
              const tk = threadKey(t);
              const checked = forwardTargets.includes(tk);
              return (
                <label
                  key={tk}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: "10px",
                    padding: "8px 10px",
                    borderRadius: "12px",
                    cursor: "pointer",
                    background: checked ? "var(--md-secondary-container)" : "transparent",
                  }}
                >
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={() =>
                      setForwardTargets((prev) =>
                        prev.includes(tk) ? prev.filter((x) => x !== tk) : [...prev, tk],
                      )
                    }
                  />
                  <Avatar name={t.name} avatarKey={tk} isGroup={t.kind === "group"} size={34} />
                  <span class="t-body-md">{t.name}</span>
                </label>
              );
            })}
          </div>
        </M3Dialog>
      )}

      {/* Set Reminder Dialog */}
      {reminderMsg && (
        <M3Dialog
          title="Set reminder"
          onClose={() => setReminderMsg(null)}
          actions={
            <>
              <button type="button" class="m3-btn m3-btn-text" onClick={() => setReminderMsg(null)}>
                Cancel
              </button>
              <button
                type="button"
                class="m3-btn m3-btn-filled"
                disabled={!reminderAt}
                onClick={async () => {
                  await store.client.remindersAdd({
                    id: `rem-${Date.now()}`,
                    kind: thread.kind,
                    threadId: thread.id,
                    threadName: thread.name,
                    messageId: reminderMsg.id,
                    text: reminderMsg.text || "Reminder",
                    remindAt: new Date(reminderAt).getTime(),
                    createdAt: Date.now(),
                  });
                  await store.refreshRelayAndSchedules();
                  store.showSnackbar("Reminder saved");
                  setReminderMsg(null);
                }}
              >
                Save reminder
              </button>
            </>
          }
        >
          <p class="t-body-md t-muted" style={{ marginTop: 0 }}>
            “{reminderMsg.text || "Attachment"}”
          </p>
          <input
            type="datetime-local"
            class="m3-input"
            value={reminderAt}
            onInput={(e) => setReminderAt((e.target as HTMLInputElement).value)}
          />
        </M3Dialog>
      )}

      {lightbox && <MediaLightbox item={lightbox} onClose={() => setLightbox(null)} />}

      {activePoll && (
        <PollDetailModal
          poll={state.pollsById[activePoll.pollId] ?? activePoll}
          store={store}
          onClose={() => setActivePoll(null)}
        />
      )}
    </div>
  );
}
