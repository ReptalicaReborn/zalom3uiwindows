/**
 * M3E MessageBubble supporting:
 *  - Grouped 20px/4px corners within 5-min runs
 *  - Frameless photos/GIFs/videos, animated stickers, voice player, file cards, link cards
 *  - OA/ZNS embed cards with CTA + one-click OTP Copy
 *  - Contact cards, location cards, call logs, interactive Polls
 *  - Hover HorizontalFloatingToolbar + quick reactions + custom reaction
 *  - Double-click ❤️ reaction, Screen Privacy blur-to-peek, inline translation
 */
import { useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import {
  Avatar,
  DeliveryIcon,
  HighlightText,
  HorizontalFloatingToolbar,
} from "../components/M3EPrimitives";
import {
  QUICK_REACTIONS,
  type ChatMessage,
  type PollDetail,
  type ScreenPrivacySettings,
} from "../state/models";
import {
  deliveryState,
  extractOtpCode,
  formatBytes,
  formatClock,
  formatDuration,
  senderNameColor,
  type BubbleGrouping,
} from "../utils/format";
import type { LightboxItem } from "./MediaLightbox";

export interface MessageBubbleProps {
  msg: ChatMessage;
  grouping: BubbleGrouping;
  isDark: boolean;
  isGroup: boolean;
  searchQuery: string;
  isHighlighted: boolean;
  multiSelect: boolean;
  selected: boolean;
  onToggleSelect: () => void;
  privacy: ScreenPrivacySettings;
  showOtpCard: boolean;
  doubleClickHeart: boolean;
  customReactions: string[];
  poll?: PollDetail;
  translation?: string;
  onReply: (msg: ChatMessage) => void;
  onReact: (msg: ChatMessage, key: string | null, custom?: boolean) => void;
  onRecall: (msg: ChatMessage) => void;
  onDelete: (msg: ChatMessage) => void;
  onForward: (msg: ChatMessage) => void;
  onCopy: (text: string, label?: string) => void;
  onSaveBookmark: (msg: ChatMessage) => void;
  onTranslate: (msg: ChatMessage) => void;
  onSetReminder: (msg: ChatMessage) => void;
  onPinNote?: (msg: ChatMessage) => void;
  onJumpToMsg: (msgId: string) => void;
  onOpenLightbox: (item: LightboxItem) => void;
  onVotePoll: (pollId: number, optionIds: number[]) => void;
  onOpenPollModal: (poll: PollDetail) => void;
  onContextMenu: (e: MouseEvent, msg: ChatMessage) => void;
}

export function MessageBubble({
  msg,
  grouping,
  isDark,
  isGroup,
  searchQuery,
  isHighlighted,
  multiSelect,
  selected,
  onToggleSelect,
  privacy,
  showOtpCard,
  doubleClickHeart,
  customReactions,
  poll,
  translation,
  onReply,
  onReact,
  onRecall,
  onDelete,
  onForward,
  onCopy,
  onSaveBookmark,
  onTranslate,
  onSetReminder,
  onPinNote,
  onJumpToMsg,
  onOpenLightbox,
  onVotePoll,
  onOpenPollModal,
  onContextMenu,
}: MessageBubbleProps) {
  const [peeked, setPeeked] = useState(false);
  const [showMoreReacts, setShowMoreReacts] = useState(false);
  const [playingVoice, setPlayingVoice] = useState(false);

  const self = Boolean(msg.isSelf);
  const att = msg.attachment;
  const kind = att?.kind ?? null;
  const isFrameless =
    !msg.recalled && (kind === "photo" || kind === "gif" || kind === "video" || kind === "sticker" || kind === "poll");
  const delivery = deliveryState(msg);
  const otp =
    !msg.recalled && showOtpCard
      ? msg.otp || att?.otp || extractOtpCode(msg.text || "")
      : null;

  const blurred = privacy.enabled && privacy.blurMessages && !peeked;

  const handleVoteToggle = (p: PollDetail, optionId: number) => {
    if (!p.canVote || p.closed) return;
    let nextIds: number[];
    if (p.allowMultiple) {
      nextIds = p.myVotes.includes(optionId)
        ? p.myVotes.filter((id) => id !== optionId)
        : [...p.myVotes, optionId];
    } else {
      nextIds = p.myVotes.includes(optionId) ? [] : [optionId];
    }
    onVotePoll(p.pollId, nextIds);
  };

  const renderAttachment = () => {
    if (!att || msg.recalled) return null;

    if (kind === "photo" || kind === "gif") {
      const src = att.thumb || att.href || "";
      return (
        <div
          style={{
            borderRadius: "18px",
            overflow: "hidden",
            maxWidth: "320px",
            cursor: src ? "pointer" : "default",
            background: "var(--md-surface-container)",
          }}
          onClick={() => src && onOpenLightbox({ url: att.href || src, kind: kind === "gif" ? "gif" : "photo", title: att.title || undefined })}
        >
          {src ? (
            <img
              src={src}
              alt={att.title || "Photo"}
              style={{ display: "block", maxWidth: "320px", maxHeight: "340px", objectFit: "cover" }}
            />
          ) : (
            <div style={{ padding: "28px 36px", display: "flex", alignItems: "center", gap: "8px" }}>
              <Icon name="photo" size={24} />
              <span class="t-body-md">{att.title || "Photo"}</span>
            </div>
          )}
        </div>
      );
    }

    if (kind === "video") {
      const src = att.href || "";
      return (
        <div
          style={{
            position: "relative",
            borderRadius: "18px",
            overflow: "hidden",
            maxWidth: "320px",
            cursor: src ? "pointer" : "default",
            background: "#111",
          }}
          onClick={() => src && onOpenLightbox({ url: src, kind: "video", title: att.title || "Video" })}
        >
          {att.thumb ? (
            <img src={att.thumb} alt="" style={{ display: "block", width: "100%", maxHeight: "260px", objectFit: "cover" }} />
          ) : (
            <div style={{ width: "260px", height: "160px", display: "flex", alignItems: "center", justifyContent: "center", color: "#fff" }}>
              <Icon name="video" size={40} color="#fff" />
            </div>
          )}
          <div
            style={{
              position: "absolute",
              inset: 0,
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              background: "rgba(0,0,0,0.28)",
            }}
          >
            <div
              style={{
                width: "48px",
                height: "48px",
                borderRadius: "50%",
                background: "rgba(0,0,0,0.65)",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Icon name="play" size={28} color="#fff" />
            </div>
          </div>
          {att.duration != null && (
            <span
              class="t-label-sm"
              style={{
                position: "absolute",
                bottom: "8px",
                right: "8px",
                background: "rgba(0,0,0,0.65)",
                color: "#fff",
                padding: "2px 7px",
                borderRadius: "99px",
              }}
            >
              {formatDuration(att.duration)}
            </span>
          )}
        </div>
      );
    }

    if (kind === "sticker") {
      return att.thumb ? (
        <img
          src={att.thumb}
          alt="Sticker"
          style={{ width: "132px", height: "132px", objectFit: "contain", display: "block" }}
        />
      ) : (
        <div
          style={{
            width: "96px",
            height: "96px",
            borderRadius: "20px",
            background: "var(--md-surface-container)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            fontSize: "42px",
          }}
        >
          🎭
        </div>
      );
    }

    if (kind === "voice") {
      return (
        <div style={{ display: "flex", alignItems: "center", gap: "10px", minWidth: "200px" }}>
          <button
            type="button"
            class="m3-icon-btn"
            style={{
              background: self ? "rgba(255,255,255,0.2)" : "var(--md-primary-container)",
              color: self ? "var(--chat-on-outgoing)" : "var(--md-on-primary-container)",
              width: "36px",
              height: "36px",
            }}
            onClick={() => setPlayingVoice((p) => !p)}
            aria-label={playingVoice ? "Pause voice" : "Play voice"}
          >
            <Icon name={playingVoice ? "pause" : "play"} size={20} />
          </button>
          <div style={{ flex: 1 }}>
            <div style={{ display: "flex", gap: "2px", alignItems: "center", height: "20px" }}>
              {[7, 13, 18, 11, 16, 9, 19, 14, 10, 15, 12, 8, 16, 11].map((h, idx) => (
                <span
                  key={idx}
                  style={{
                    width: "3px",
                    height: `${h}px`,
                    borderRadius: "2px",
                    background: "currentColor",
                    opacity: playingVoice && idx < 7 ? 1 : 0.45,
                  }}
                />
              ))}
            </div>
            <div class="t-label-sm" style={{ opacity: 0.8, marginTop: "2px" }}>
              {formatDuration(att.duration ?? 0)}
            </div>
          </div>
          {att.href && playingVoice && (
            <audio
              src={att.href}
              autoPlay
              onEnded={() => setPlayingVoice(false)}
              style={{ display: "none" }}
            />
          )}
        </div>
      );
    }

    if (kind === "file") {
      return (
        <a
          href={att.href || "#"}
          target="_blank"
          rel="noreferrer"
          style={{
            display: "flex",
            alignItems: "center",
            gap: "12px",
            textDecoration: "none",
            color: "inherit",
            minWidth: "210px",
          }}
        >
          <div
            style={{
              width: "40px",
              height: "40px",
              borderRadius: "12px",
              background: self ? "rgba(255,255,255,0.18)" : "var(--md-primary-container)",
              color: self ? "var(--chat-on-outgoing)" : "var(--md-on-primary-container)",
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              flexShrink: 0,
            }}
          >
            <Icon name="file" size={22} />
          </div>
          <div style={{ minWidth: 0, flex: 1 }}>
            <div class="t-title-sm" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {att.title || "File"}
            </div>
            <div class="t-label-sm" style={{ opacity: 0.78 }}>
              {[att.fileExt?.toUpperCase(), att.size ? formatBytes(att.size) : null]
                .filter(Boolean)
                .join(" · ")}
            </div>
          </div>
        </a>
      );
    }

    if (kind === "poll") {
      const p = poll;
      return (
        <div class="poll-card">
          <div style={{ display: "flex", alignItems: "center", gap: "8px", marginBottom: "6px" }}>
            <Icon name="poll" size={18} color="var(--md-primary)" />
            <span class="t-label-md" style={{ color: "var(--md-primary)", fontWeight: 700 }}>
              {p?.closed ? "CLOSED POLL" : "POLL"}
            </span>
          </div>
          <div class="t-title-md" style={{ marginBottom: "6px" }}>
            {p?.question || att.poll?.question || msg.text}
          </div>
          {p ? (
            <>
              {p.options.map((opt) => {
                const share = p.resultsHidden || p.totalVotes <= 0 ? 0 : Math.round((opt.votes / p.totalVotes) * 100);
                return (
                  <button
                    key={opt.id}
                    type="button"
                    class={`poll-option-btn${opt.voted ? " voted" : ""}`}
                    disabled={!p.canVote || p.closed}
                    onClick={() => handleVoteToggle(p, opt.id)}
                  >
                    <div class="poll-option-bar" style={{ width: `${share}%` }} />
                    <span style={{ position: "relative", zIndex: 1, display: "flex", alignItems: "center", gap: "6px" }}>
                      {opt.voted && <Icon name="check_circle" size={16} color="var(--md-primary)" />}
                      <span>{opt.text}</span>
                    </span>
                    <span class="t-label-md t-tabular" style={{ position: "relative", zIndex: 1, opacity: 0.85 }}>
                      {p.resultsHidden ? "" : `${opt.votes} (${share}%)`}
                    </span>
                  </button>
                );
              })}
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  marginTop: "10px",
                }}
              >
                <span class="t-label-md t-muted">
                  {p.resultsHidden
                    ? "Vote to see results"
                    : p.totalVotes === 0
                      ? "No votes yet"
                      : p.totalVotes === 1
                        ? "1 vote"
                        : `${p.totalVotes} votes`}
                </span>
                <button
                  type="button"
                  class="m3-btn m3-btn-text"
                  style={{ padding: "4px 10px", fontSize: "12.5px" }}
                  onClick={() => onOpenPollModal(p)}
                >
                  Details & Options
                </button>
              </div>
            </>
          ) : (
            <div class="t-body-sm t-muted">Loading poll…</div>
          )}
        </div>
      );
    }

    if (kind === "call") {
      const c = att.call;
      const label = c?.missed
        ? c.video
          ? "Missed video call"
          : "Missed voice call"
        : c?.outgoing
          ? c.video
            ? "Outgoing video call"
            : "Outgoing voice call"
          : c?.video
            ? "Incoming video call"
            : "Incoming voice call";
      return (
        <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
          <Icon
            name={c?.missed ? "call_missed" : c?.video ? "videocam" : "call"}
            size={20}
            color={c?.missed ? "var(--md-error)" : "currentColor"}
          />
          <div>
            <div class="t-title-sm">{label}</div>
            {att.duration != null && att.duration > 0 && (
              <div class="t-label-sm" style={{ opacity: 0.78 }}>
                {formatDuration(att.duration)}
              </div>
            )}
          </div>
        </div>
      );
    }

    if (kind === "contact") {
      return (
        <div style={{ display: "flex", alignItems: "center", gap: "10px", minWidth: "200px" }}>
          <Avatar name={att.title || "Contact"} avatarKey={att.userId || att.title || "c"} size={38} />
          <div>
            <div class="t-title-sm">{att.title || "Contact card"}</div>
            {att.phone && <div class="t-label-sm" style={{ opacity: 0.8 }}>{att.phone}</div>}
          </div>
        </div>
      );
    }

    if (kind === "location") {
      return (
        <a
          href={att.href || "#"}
          target="_blank"
          rel="noreferrer"
          style={{ display: "flex", alignItems: "center", gap: "10px", textDecoration: "none", color: "inherit" }}
        >
          <Icon name="location" size={22} />
          <div>
            <div class="t-title-sm">{att.title || "Shared location"}</div>
            {att.description && <div class="t-body-sm" style={{ opacity: 0.8 }}>{att.description}</div>}
          </div>
        </a>
      );
    }

    if (kind === "link" || kind === "embed") {
      return (
        <div
          style={{
            marginTop: msg.text ? "8px" : 0,
            padding: "10px 12px",
            borderRadius: "14px",
            background: self ? "rgba(255,255,255,0.14)" : "var(--md-surface-container-low)",
            color: self ? "var(--chat-on-outgoing)" : "var(--md-on-surface)",
          }}
        >
          {att.domain && (
            <div class="t-label-sm" style={{ opacity: 0.72, marginBottom: "2px" }}>
              {att.domain}
            </div>
          )}
          {att.title && <div class="t-title-sm">{att.title}</div>}
          {att.description && (
            <div class="t-body-sm" style={{ opacity: 0.85, marginTop: "3px" }}>
              {att.description}
            </div>
          )}
          {att.actionLabel && att.href && (
            <a
              href={att.href}
              target="_blank"
              rel="noreferrer"
              class="m3-btn m3-btn-tonal"
              style={{ marginTop: "8px", padding: "6px 14px", fontSize: "12.5px", textDecoration: "none" }}
            >
              {att.actionLabel}
            </a>
          )}
        </div>
      );
    }

    return null;
  };

  return (
    <div
      id={`msg-${msg.id}`}
      class={`msg-row${self ? " self" : ""}${grouping.isFirstInGroup ? " group-start" : ""}${isHighlighted ? " highlight-flash" : ""}`}
      onContextMenu={(e) => {
        e.preventDefault();
        onContextMenu(e, msg);
      }}
    >
      {multiSelect && (
        <input
          type="checkbox"
          checked={selected}
          onChange={onToggleSelect}
          style={{ margin: "0 6px 8px 0", width: "18px", height: "18px", accentColor: "var(--md-primary)" }}
        />
      )}

      {/* Group incoming avatar slot */}
      {isGroup && !self && (
        <div style={{ width: "32px", flexShrink: 0 }}>
          {grouping.showAvatar && (
            <Avatar
              name={msg.fromName || "?"}
              avatarKey={msg.fromId || msg.fromName || "u"}
              size={32}
              hidePrivacy={privacy.enabled && privacy.hideAvatars}
            />
          )}
        </div>
      )}

      <div class="msg-bubble-wrap">
        {grouping.showSenderName && (
          <div
            class="t-label-md"
            style={{
              color: senderNameColor(msg.fromId || msg.fromName || "u", isDark),
              fontWeight: 600,
              marginLeft: "10px",
              marginBottom: "2px",
            }}
          >
            {privacy.enabled && privacy.hideNames ? "Member" : msg.fromName || "Member"}
          </div>
        )}

        {/* Hover Floating Toolbar */}
        {!msg.recalled && !multiSelect && (
          <div class="msg-hover-actions">
            <HorizontalFloatingToolbar>
              {QUICK_REACTIONS.slice(0, 4).map((r) => (
                <button
                  key={r.key}
                  type="button"
                  class="m3-icon-btn"
                  style={{ width: "28px", height: "28px", fontSize: "14px" }}
                  title={`React ${r.emoji}`}
                  onClick={() => onReact(msg, r.key)}
                >
                  {r.emoji}
                </button>
              ))}
              <button
                type="button"
                class="m3-icon-btn"
                style={{ width: "28px", height: "28px" }}
                title="More reactions"
                onClick={() => setShowMoreReacts((v) => !v)}
              >
                <Icon name="add" size={16} />
              </button>
              <button
                type="button"
                class="m3-icon-btn"
                style={{ width: "28px", height: "28px" }}
                title="Reply"
                onClick={() => onReply(msg)}
              >
                <Icon name="reply" size={16} />
              </button>
              <button
                type="button"
                class="m3-icon-btn"
                style={{ width: "28px", height: "28px" }}
                title="Forward"
                onClick={() => onForward(msg)}
              >
                <Icon name="forward" size={16} />
              </button>
              <button
                type="button"
                class="m3-icon-btn"
                style={{ width: "28px", height: "28px" }}
                title="Save message"
                onClick={() => onSaveBookmark(msg)}
              >
                <Icon name="bookmark" size={16} />
              </button>
              {self && (
                <button
                  type="button"
                  class="m3-icon-btn"
                  style={{ width: "28px", height: "28px" }}
                  title="Recall"
                  onClick={() => onRecall(msg)}
                >
                  <Icon name="recall" size={16} />
                </button>
              )}
              <button
                type="button"
                class="m3-icon-btn"
                style={{ width: "28px", height: "28px" }}
                title="More actions"
                onClick={(e) => onContextMenu(e as unknown as MouseEvent, msg)}
              >
                <Icon name="more_vert" size={16} />
              </button>
            </HorizontalFloatingToolbar>

            {showMoreReacts && (
              <div
                class="floating-toolbar"
                style={{ marginTop: "4px", flexWrap: "wrap", maxWidth: "240px" }}
              >
                {QUICK_REACTIONS.slice(4).map((r) => (
                  <button
                    key={r.key}
                    type="button"
                    class="m3-icon-btn"
                    style={{ width: "28px", height: "28px", fontSize: "14px" }}
                    onClick={() => {
                      onReact(msg, r.key);
                      setShowMoreReacts(false);
                    }}
                  >
                    {r.emoji}
                  </button>
                ))}
                {customReactions.map((em) => (
                  <button
                    key={em}
                    type="button"
                    class="m3-icon-btn"
                    style={{ width: "28px", height: "28px", fontSize: "14px" }}
                    onClick={() => {
                      onReact(msg, em, true);
                      setShowMoreReacts(false);
                    }}
                  >
                    {em}
                  </button>
                ))}
              </div>
            )}
          </div>
        )}

        {/* Bubble Body */}
        <div
          class={`msg-bubble${isFrameless ? " frameless" : ""}${msg.recalled ? " recalled" : ""}${blurred ? " privacy-blurred" : ""}${peeked ? " peeked" : ""}`}
          style={{ borderRadius: isFrameless ? undefined : grouping.borderRadius }}
          onClick={() => {
            if (privacy.enabled && privacy.blurMessages) setPeeked((v) => !v);
          }}
          onDblClick={() => {
            if (doubleClickHeart && !msg.recalled) onReact(msg, "heart");
          }}
        >
          {msg.recalled ? (
            <div>
              <span>Message recalled</span>
              {msg.recalledText && (
                <div class="t-body-sm" style={{ marginTop: "4px", opacity: 0.85, fontStyle: "normal" }}>
                  Kept original: “{msg.recalledText}”
                </div>
              )}
            </div>
          ) : (
            <>
              {msg.quote && (
                <div
                  class="msg-quote-box"
                  onClick={(e) => {
                    e.stopPropagation();
                    if (msg.quote?.msgId) onJumpToMsg(msg.quote.msgId);
                  }}
                >
                  <div style={{ fontWeight: 600 }}>{msg.quote.fromName || "Reply"}</div>
                  <div style={{ opacity: 0.85, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    {msg.quote.text || "Attachment"}
                  </div>
                </div>
              )}

              {renderAttachment()}

              {msg.text && kind !== "poll" && kind !== "call" && (
                <span class="t-body-lg">
                  <HighlightText text={msg.text} query={searchQuery} />
                </span>
              )}

              {translation && (
                <div
                  class="t-body-sm"
                  style={{
                    marginTop: "6px",
                    paddingTop: "6px",
                    borderTop: "1px solid rgba(128,128,128,0.28)",
                    opacity: 0.9,
                  }}
                >
                  <Icon name="translate" size={13} style={{ marginRight: "4px", verticalAlign: "-2px" }} />
                  {translation}
                </div>
              )}

              {otp && (
                <div class="otp-card">
                  <div>
                    <div class="t-label-sm" style={{ opacity: 0.8 }}>
                      ONE-TIME CODE
                    </div>
                    <div class="otp-code-text">{otp}</div>
                  </div>
                  <button
                    type="button"
                    class="m3-btn m3-btn-filled"
                    style={{ padding: "7px 14px", fontSize: "13px" }}
                    onClick={(e) => {
                      e.stopPropagation();
                      onCopy(otp, `Copied OTP ${otp}`);
                    }}
                  >
                    <Icon name="copy" size={16} />
                    Copy OTP
                  </button>
                </div>
              )}

              {!isFrameless && (
                <span class="msg-meta">
                  <span>{formatClock(msg.ts)}</span>
                  {self && (
                    <DeliveryIcon
                      state={delivery}
                      tint={self ? "var(--chat-on-outgoing)" : "var(--md-on-surface-variant)"}
                      background="var(--chat-outgoing)"
                    />
                  )}
                </span>
              )}
            </>
          )}
        </div>

        {/* Reactions */}
        {msg.reactions && msg.reactions.length > 0 && !msg.recalled && (
          <div class="msg-reactions">
            {msg.reactions.map((r) => (
              <button
                key={r.key}
                type="button"
                class={`msg-reaction-pill${r.mine ? " mine" : ""}`}
                onClick={() => onReact(msg, r.mine ? null : r.key)}
                title={r.mine ? "Remove reaction" : `Add ${r.emoji}`}
              >
                <span>{r.emoji}</span>
                <span class="t-label-sm">{r.count}</span>
              </button>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
