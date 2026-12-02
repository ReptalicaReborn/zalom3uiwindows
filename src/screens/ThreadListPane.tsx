/**
 * M3E Left ThreadListPane:
 *  - Own avatar (opens Settings), Contacts (with badge), Search (Ctrl+K), overflow menu
 *  - Reconnect banner when disconnected/paused/resuming
 *  - Connected Pill Filter Bar (All / Unread / Groups) + Label chips
 *  - Pinned section, Hidden/Official Accounts collapsible row, Message Requests row
 *  - VIP stars, drafts, typing indicators, delivery icons, right-click context menu
 *  - Global message search with diacritic-folded highlights
 *  - Expressive FAB (SoftBurst in 4x faster mode)
 */
import { useEffect, useMemo, useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import {
  Avatar,
  ConnectedButtonGroup,
  CountBadge,
  DeleteConversationDialog,
  DeliveryIcon,
  FourXBadge,
  HighlightText,
  MuteDialog,
  SearchPill,
  SectionHeader,
} from "../components/M3EPrimitives";
import {
  threadKey,
  type ChatLabel,
  type MessageSearchHit,
  type ThreadSummary,
} from "../state/models";
import type { AppStore, StoreState } from "../state/store";
import {
  deliveryState,
  foldForSearch,
  formatThreadTime,
  previewMessage,
} from "../utils/format";

type FilterTab = "all" | "unread" | "groups";

export interface ThreadListPaneProps {
  store: AppStore;
  state: StoreState;
  searchInputRef: { current: HTMLInputElement | null };
}

export function ThreadListPane({ store, state, searchInputRef }: ThreadListPaneProps) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<FilterTab>("all");
  const [selectedLabelId, setSelectedLabelId] = useState<number | null>(null);
  const [showOfficialExpanded, setShowOfficialExpanded] = useState(false);
  const [showMenu, setShowMenu] = useState(false);
  const [ctxThread, setCtxThread] = useState<{ thread: ThreadSummary; x: number; y: number } | null>(null);
  const [muteTarget, setMuteTarget] = useState<ThreadSummary | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<ThreadSummary | null>(null);
  const [globalHits, setGlobalHits] = useState<MessageSearchHit[]>([]);

  const privacy = state.settings.extras.screenPrivacy;
  const vipSet = useMemo(() => new Set(state.settings.extras.vipThreadKeys), [state.settings.extras.vipThreadKeys]);

  // Global message search when typing >= 2 chars
  useEffect(() => {
    const q = query.trim();
    if (q.length < 2) {
      setGlobalHits([]);
      return;
    }
    const timer = setTimeout(() => {
      void store.client
        .searchMessages(q, 30)
        .then((res) => setGlobalHits(res.results ?? []))
        .catch(() => setGlobalHits([]));
    }, 220);
    return () => clearTimeout(timer);
  }, [query, store]);

  useEffect(() => {
    const closeMenus = () => {
      setCtxThread(null);
      setShowMenu(false);
    };
    window.addEventListener("click", closeMenus);
    return () => window.removeEventListener("click", closeMenus);
  }, []);

  const unreadTotal = useMemo(
    () => state.threads.reduce((acc, t) => acc + (t.unread > 0 ? 1 : 0), 0),
    [state.threads],
  );

  const selectedLabel: ChatLabel | null = useMemo(
    () => state.labels.find((l) => l.id === selectedLabelId) ?? null,
    [state.labels, selectedLabelId],
  );

  const { pinned, regular, officialAccounts, messageRequests } = useMemo(() => {
    const q = foldForSearch(query.trim());
    const list = state.threads
      .filter((t) => {
        if (filter === "unread" && t.unread <= 0) return false;
        if (filter === "groups" && t.kind !== "group") return false;
        if (selectedLabel && !selectedLabel.conversations.includes(threadKey(t))) return false;
        if (q) {
          const nameMatch = foldForSearch(t.name).includes(q);
          const prevMatch = foldForSearch(previewMessage(t.lastMessage)).includes(q);
          if (!nameMatch && !prevMatch) return false;
        }
        return true;
      })
      .sort((a, b) => (b.lastMessage?.ts ?? 0) - (a.lastMessage?.ts ?? 0));

    const pinnedList: ThreadSummary[] = [];
    const regularList: ThreadSummary[] = [];
    const oaList: ThreadSummary[] = [];
    const reqList: ThreadSummary[] = [];

    for (const t of list) {
      if (t.isStranger) {
        reqList.push(t);
      } else if (t.isOfficialAccount && state.settings.extras.collapseOfficialAccounts && !q) {
        oaList.push(t);
      } else if (t.pinned) {
        pinnedList.push(t);
      } else {
        regularList.push(t);
      }
    }
    return {
      pinned: pinnedList,
      regular: regularList,
      officialAccounts: oaList,
      messageRequests: reqList,
    };
  }, [state.threads, filter, selectedLabel, query, state.settings.extras.collapseOfficialAccounts]);

  const toggleVip = (t: ThreadSummary) => {
    const k = threadKey(t);
    void store.updateSettings((s) => {
      const exists = s.extras.vipThreadKeys.includes(k);
      return {
        ...s,
        extras: {
          ...s.extras,
          vipThreadKeys: exists
            ? s.extras.vipThreadKeys.filter((x) => x !== k)
            : [...s.extras.vipThreadKeys, k],
        },
      };
    });
  };

  const renderThreadRow = (t: ThreadSummary) => {
    const k = threadKey(t);
    const active = state.activeThread && threadKey(state.activeThread) === k;
    const typing = state.typingByThread[k];
    const draft = state.draftsByThread[k]?.trim();
    const isVip = vipSet.has(k);
    const deliv = t.lastMessage ? deliveryState(t.lastMessage) : null;
    const displayName = privacy.enabled && privacy.hideNames ? "Hidden chat" : t.name;
    const previewText = typing
      ? `${typing.name || "Someone"} is typing…`
      : draft
        ? `Draft: ${draft}`
        : privacy.enabled && privacy.hidePreviews
          ? "Message hidden"
          : previewMessage(t.lastMessage);

    return (
      <div
        key={k}
        class={`thread-row${active ? " selected" : ""}${t.unread > 0 ? " unread" : ""}`}
        onClick={() => void store.openThread({ kind: t.kind, id: t.id })}
        onContextMenu={(e) => {
          e.preventDefault();
          setCtxThread({ thread: t, x: e.clientX, y: e.clientY });
        }}
      >
        <Avatar
          name={t.name}
          url={t.avatar}
          avatarKey={k}
          isGroup={t.kind === "group"}
          size={state.settings.appearance.compactList ? 40 : 48}
          hidePrivacy={privacy.enabled && privacy.hideAvatars}
        />
        <div class="thread-row-main">
          <div class="thread-row-top">
            <div class="thread-row-name">
              {isVip && <Icon name="star_filled" size={14} color="#E6B422" />}
              <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                <HighlightText text={displayName} query={query} />
              </span>
              {t.mutedUntil != null && (
                <Icon name="mute" size={14} color="var(--md-on-surface-variant)" />
              )}
            </div>
            <span class="thread-row-time">
              {t.lastMessage?.ts ? formatThreadTime(t.lastMessage.ts) : ""}
            </span>
          </div>
          <div class="thread-row-bottom">
            <div class="thread-row-preview">
              {!typing && !draft && deliv && (
                <DeliveryIcon
                  state={deliv}
                  tint="var(--md-on-surface-variant)"
                  background={active ? "var(--md-secondary-container)" : "var(--md-surface)"}
                />
              )}
              <span
                style={{
                  color: typing
                    ? "var(--md-primary)"
                    : draft
                      ? "var(--md-error)"
                      : undefined,
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                }}
              >
                {previewText}
              </span>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: "4px", flexShrink: 0 }}>
              {t.pinned && <Icon name="pin" size={13} color="var(--md-on-surface-variant)" />}
              {t.unread > 0 && (
                <CountBadge
                  text={t.unread > 99 ? "99+" : String(t.unread)}
                  muted={t.mutedUntil != null}
                />
              )}
            </div>
          </div>
        </div>
      </div>
    );
  };

  const showReconnectBanner =
    state.status.state === "disconnected" ||
    state.status.state === "paused" ||
    state.status.resuming;

  return (
    <aside class="left-pane">
      {/* Top Bar */}
      <div class="thread-top-bar">
        <Avatar
          name={state.status.ownName || "Me"}
          url={state.status.ownAvatar || undefined}
          avatarKey={state.status.ownId || "self"}
          size={36}
          onClick={() => store.setActiveModal("settings", "appearance")}
        />
        <div class="t-title-lg" style={{ flex: 1, marginLeft: "4px" }}>
          Zalỏ
        </div>
        <button
          type="button"
          class="m3-icon-btn"
          title="Contacts & Friend Requests"
          aria-label="Contacts"
          onClick={() => store.setActiveModal("contacts")}
        >
          <Icon name="contacts" size={20} />
          {state.friendRequests.length > 0 && (
            <span
              style={{
                position: "absolute",
                top: "4px",
                right: "4px",
                width: "9px",
                height: "9px",
                borderRadius: "50%",
                background: "var(--md-error)",
              }}
            />
          )}
        </button>
        <button
          type="button"
          class="m3-icon-btn"
          title="Settings (Ctrl+,)"
          aria-label="Settings"
          onClick={() => store.setActiveModal("settings", "appearance")}
        >
          <Icon name="settings" size={20} />
        </button>
        <div style={{ position: "relative" }}>
          <button
            type="button"
            class="m3-icon-btn"
            title="More options"
            aria-label="More options"
            onClick={(e) => {
              e.stopPropagation();
              setShowMenu((v) => !v);
            }}
          >
            <Icon name="more_vert" size={20} />
          </button>
          {showMenu && (
            <div class="context-menu" style={{ position: "absolute", right: 0, top: "42px" }}>
              <button
                type="button"
                class="context-menu-item"
                onClick={() => store.setActiveModal("saved_messages")}
              >
                <Icon name="bookmark" size={18} />
                Saved Messages ({state.settings.savedMessages.length})
              </button>
              <button
                type="button"
                class="context-menu-item"
                onClick={() => store.setActiveModal("history_sync")}
              >
                <Icon name="history" size={18} />
                History Sync
              </button>
              <button
                type="button"
                class="context-menu-item"
                onClick={() => store.setActiveModal("settings", "connection")}
              >
                <Icon name="devices" size={18} />
                Relay to Android
              </button>
              {state.settings.security.appLockEnabled && (
                <button
                  type="button"
                  class="context-menu-item"
                  onClick={() => store.lockNow()}
                >
                  <Icon name="lock" size={18} />
                  Lock Zalỏ
                </button>
              )}
              <button
                type="button"
                class="context-menu-item"
                onClick={() => void store.refreshAllData()}
              >
                <Icon name="refresh" size={18} />
                Refresh chats
              </button>
            </div>
          )}
        </div>
      </div>

      {/* Reconnect Banner */}
      {showReconnectBanner && (
        <div
          style={{
            margin: "4px 12px 6px",
            padding: "8px 12px",
            borderRadius: "14px",
            background: "var(--md-error-container)",
            color: "var(--md-on-error-container)",
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "8px",
          }}
        >
          <span class="t-body-sm" style={{ fontWeight: 600 }}>
            {state.status.state === "paused"
              ? "Listener paused"
              : state.status.resuming
                ? "Connecting…"
                : "Disconnected from Zalo"}
          </span>
          <button
            type="button"
            class="m3-btn m3-btn-tonal"
            style={{ padding: "4px 12px", fontSize: "12px" }}
            onClick={() =>
              void (state.status.state === "paused"
                ? store.client.resumeListener()
                : store.client.reconnect()
              ).catch(() => {})
            }
          >
            Reconnect
          </button>
        </div>
      )}

      {/* Search Pill */}
      <div style={{ padding: "4px 12px 8px" }}>
        <SearchPill
          value={query}
          onInput={setQuery}
          placeholder="Search chats & messages (Ctrl+K)"
          inputRef={searchInputRef}
        />
      </div>

      {/* Connected Pill Filter Bar */}
      <div style={{ padding: "0 12px 4px" }}>
        <ConnectedButtonGroup
          value={filter}
          onChange={setFilter}
          options={[
            { value: "all", label: "All" },
            { value: "unread", label: "Unread", badge: unreadTotal },
            { value: "groups", label: "Groups" },
          ]}
        />
      </div>

      {/* Label Chips */}
      {state.settings.extras.labelsEnabled && state.labels.length > 0 && (
        <div class="chip-row">
          <button
            type="button"
            class={`m3-chip${selectedLabelId === null ? " selected" : ""}`}
            onClick={() => setSelectedLabelId(null)}
          >
            All labels
          </button>
          {state.labels.map((lbl) => (
            <button
              key={lbl.id}
              type="button"
              class={`m3-chip${selectedLabelId === lbl.id ? " selected" : ""}`}
              onClick={() => setSelectedLabelId((cur) => (cur === lbl.id ? null : lbl.id))}
            >
              {lbl.color && <span class="m3-chip-dot" style={{ background: lbl.color }} />}
              <span>{lbl.text}</span>
            </button>
          ))}
        </div>
      )}

      {/* Thread List Scroll */}
      <div class="thread-list-scroll">
        {pinned.length > 0 && (
          <>
            <SectionHeader text="Pinned" />
            {pinned.map(renderThreadRow)}
          </>
        )}

        {messageRequests.length > 0 && (
          <div
            class="thread-row"
            onClick={() => {
              const first = messageRequests[0];
              if (first) void store.openThread({ kind: first.kind, id: first.id });
            }}
          >
            <div
              class="m3-avatar"
              style={{
                width: "44px",
                height: "44px",
                borderRadius: "50%",
                background: "var(--md-tertiary-container)",
                color: "var(--md-on-tertiary-container)",
              }}
            >
              <Icon name="chat" size={20} />
            </div>
            <div class="thread-row-main">
              <div class="thread-row-name">Message Requests</div>
              <div class="thread-row-preview">{messageRequests.length} pending</div>
            </div>
            <CountBadge text={String(messageRequests.length)} />
          </div>
        )}

        {officialAccounts.length > 0 && (
          <>
            <div
              class="thread-row"
              onClick={() => setShowOfficialExpanded((v) => !v)}
            >
              <div
                class="m3-avatar"
                style={{
                  width: "44px",
                  height: "44px",
                  borderRadius: "14px",
                  background: "var(--md-surface-container-high)",
                  color: "var(--md-on-surface-variant)",
                }}
              >
                <Icon name="shield" size={20} />
              </div>
              <div class="thread-row-main">
                <div class="thread-row-name">Official Accounts & ZNS</div>
                <div class="thread-row-preview">
                  {officialAccounts.map((o) => o.name).join(", ")}
                </div>
              </div>
              <CountBadge
                text={String(officialAccounts.reduce((a, b) => a + b.unread, 0) || officialAccounts.length)}
                muted
              />
            </div>
            {showOfficialExpanded && (
              <div style={{ paddingLeft: "10px" }}>
                {officialAccounts.map(renderThreadRow)}
              </div>
            )}
          </>
        )}

        {regular.length > 0 && (
          <>
            {pinned.length > 0 && <SectionHeader text="All conversations" />}
            {regular.map(renderThreadRow)}
          </>
        )}

        {/* Global Message Search Hits */}
        {query.trim().length >= 2 && globalHits.length > 0 && (
          <>
            <SectionHeader text={`Messages matching “${query.trim()}”`} accent />
            {globalHits.map((hit) => (
              <div
                key={`${hit.threadKind}:${hit.threadId}:${hit.message.id}`}
                class="thread-row"
                onClick={() =>
                  void store.openThread(
                    { kind: hit.threadKind, id: hit.threadId },
                    hit.message.id,
                  )
                }
              >
                <Avatar
                  name={hit.threadName || hit.threadId}
                  url={hit.threadAvatar}
                  avatarKey={`${hit.threadKind}:${hit.threadId}`}
                  isGroup={hit.threadKind === "group"}
                  size={40}
                />
                <div class="thread-row-main">
                  <div class="thread-row-top">
                    <span class="thread-row-name">{hit.threadName || hit.threadId}</span>
                    <span class="thread-row-time">{formatThreadTime(hit.message.ts)}</span>
                  </div>
                  <div class="thread-row-preview">
                    <HighlightText text={hit.message.text} query={query} />
                  </div>
                </div>
              </div>
            ))}
          </>
        )}

        {pinned.length === 0 && regular.length === 0 && officialAccounts.length === 0 && (
          <div style={{ padding: "40px 16px", textAlign: "center" }} class="t-body-md t-muted">
            No conversations found
          </div>
        )}
      </div>

      {/* Expressive FAB (SoftBurst in 4x faster mode!) */}
      <button
        type="button"
        class="expressive-fab"
        title="New chat or group"
        aria-label="New chat or group"
        style={
          state.settings.appearance.ultraExpressive
            ? { background: "transparent", boxShadow: "none", width: "74px", height: "74px" }
            : undefined
        }
        onClick={() => store.setActiveModal("contacts")}
      >
        {state.settings.appearance.ultraExpressive ? (
          <FourXBadge size={74} compact />
        ) : (
          <Icon name="edit" size={24} />
        )}
      </button>

      {/* Right-click Thread Context Menu */}
      {ctxThread && (
        <div
          class="context-menu"
          style={{
            left: `${Math.min(ctxThread.x, window.innerWidth - 220)}px`,
            top: `${Math.min(ctxThread.y, window.innerHeight - 260)}px`,
          }}
        >
          <button
            type="button"
            class="context-menu-item"
            onClick={() => {
              const t = ctxThread.thread;
              void store.client
                .setPinned(t.kind, t.id, !t.pinned)
                .then(() => store.refreshAllData());
            }}
          >
            <Icon name={ctxThread.thread.pinned ? "pin_off" : "pin"} size={18} />
            {ctxThread.thread.pinned ? "Unpin chat" : "Pin to top"}
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => toggleVip(ctxThread.thread)}
          >
            <Icon name={vipSet.has(threadKey(ctxThread.thread)) ? "star_filled" : "star"} size={18} />
            {vipSet.has(threadKey(ctxThread.thread)) ? "Remove VIP star" : "Mark as VIP"}
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => {
              const t = ctxThread.thread;
              if (t.mutedUntil != null) {
                void store.client.setMuted(t.kind, t.id, null).then(() => store.refreshAllData());
              } else {
                setMuteTarget(t);
              }
            }}
          >
            <Icon name={ctxThread.thread.mutedUntil != null ? "unmute" : "mute"} size={18} />
            {ctxThread.thread.mutedUntil != null ? "Unmute" : "Mute notifications"}
          </button>
          <button
            type="button"
            class="context-menu-item"
            onClick={() => {
              const t = ctxThread.thread;
              void (t.unread > 0
                ? store.client.markRead(t.kind, t.id)
                : store.client.markUnread(t.kind, t.id)
              ).then(() => store.refreshAllData());
            }}
          >
            <Icon name="check_circle" size={18} />
            {ctxThread.thread.unread > 0 ? "Mark as read" : "Mark as unread"}
          </button>
          <button
            type="button"
            class="context-menu-item danger"
            onClick={() => setDeleteTarget(ctxThread.thread)}
          >
            <Icon name="delete" size={18} />
            Delete conversation
          </button>
        </div>
      )}

      {muteTarget && (
        <MuteDialog
          onClose={() => setMuteTarget(null)}
          onPick={(dur) => {
            void store.client
              .setMuted(muteTarget.kind, muteTarget.id, dur)
              .then(() => store.refreshAllData());
            setMuteTarget(null);
          }}
        />
      )}

      {deleteTarget && (
        <DeleteConversationDialog
          onClose={() => setDeleteTarget(null)}
          onConfirm={() => {
            void store.client
              .deleteThread(deleteTarget.kind, deleteTarget.id)
              .then(() => {
                if (
                  state.activeThread &&
                  threadKey(state.activeThread) === threadKey(deleteTarget)
                ) {
                  void store.openThread(null);
                }
                return store.refreshAllData();
              });
            setDeleteTarget(null);
          }}
        />
      )}
    </aside>
  );
}
