/**
 * M3E ChatInfoPane (Right drawer):
 *  - Profile header & quick actions (Call, Pin, Mute, Export)
 *  - Shared media grid
 *  - Per-chat accent swatch picker & wallpaper picker
 *  - Private chat notes & disappearing message TTL
 *  - Labels assignment
 *  - 1:1 alias / block / remove friend
 *  - Group rename / members / deputies / invite link / board notes / leave
 */
import { useEffect, useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { Avatar, ExpressiveSettingsGroup, SectionHeader, SettingsRow } from "../components/M3EPrimitives";
import {
  threadKey,
  type BoardItem,
  type ChatAccent,
  type GroupLinkInfo,
  type ThreadSummary,
} from "../state/models";
import type { AppStore, StoreState } from "../state/store";
import { ACCENT_ORDER, ACCENT_PALETTES } from "../theme/tokens";

const TTL_OPTIONS = [
  { label: "Off", ms: 0 },
  { label: "1 day", ms: 86_400_000 },
  { label: "7 days", ms: 7 * 86_400_000 },
  { label: "30 days", ms: 30 * 86_400_000 },
];

const WALLPAPERS = [
  { id: "none", label: "Default" },
  { id: "dots", label: "Subtle Dots" },
  { id: "gradient_calm", label: "Calm Tint" },
  { id: "gradient_warm", label: "Warm Gold" },
];

export interface ChatInfoPaneProps {
  store: AppStore;
  state: StoreState;
  thread: ThreadSummary;
  onClose: () => void;
}

export function ChatInfoPane({ store, state, thread, onClose }: ChatInfoPaneProps) {
  const key = threadKey(thread);
  const isGroup = thread.kind === "group";
  const details = state.threadDetailsByKey[key];
  const messages = state.messagesByThread[key] ?? [];

  const [aliasInput, setAliasInput] = useState(thread.name);
  const [groupNameInput, setGroupNameInput] = useState(thread.name);
  const [noteInput, setNoteInput] = useState(state.settings.extras.perChatNotes[key] ?? "");
  const [newBoardNote, setNewBoardNote] = useState("");
  const [groupLink, setGroupLink] = useState<GroupLinkInfo | null>(null);
  const [boardItems, setBoardItems] = useState<BoardItem[]>([]);

  useEffect(() => {
    setAliasInput(thread.name);
    setGroupNameInput(thread.name);
    setNoteInput(state.settings.extras.perChatNotes[key] ?? "");
    if (isGroup) {
      void store.client.getGroupLink(thread.id).then(setGroupLink).catch(() => {});
      void store.client
        .getGroupBoard(thread.id)
        .then((res) => setBoardItems(res.items ?? []))
        .catch(() => {});
    }
  }, [key, isGroup]);

  const sharedMedia = messages.filter(
    (m) =>
      !m.recalled &&
      (m.attachment?.kind === "photo" || m.attachment?.kind === "video" || m.attachment?.kind === "gif"),
  );

  const currentAccent = state.settings.extras.perChatAccent[key] ?? null;
  const currentWallpaper = state.settings.extras.perChatWallpaper[key] ?? "none";
  const currentTtl = state.settings.extras.perChatTtlMs[key] ?? 0;

  const setPerChatAccent = (accent: ChatAccent | null) => {
    void store.updateSettings((s) => {
      const next = { ...s.extras.perChatAccent };
      if (!accent) delete next[key];
      else next[key] = accent;
      return { ...s, extras: { ...s.extras, perChatAccent: next } };
    });
  };

  const setPerChatWallpaper = (wp: string) => {
    void store.updateSettings((s) => ({
      ...s,
      extras: { ...s.extras, perChatWallpaper: { ...s.extras.perChatWallpaper, [key]: wp } },
    }));
  };

  const savePrivateNote = () => {
    void store.updateSettings((s) => {
      const next = { ...s.extras.perChatNotes };
      if (!noteInput.trim()) delete next[key];
      else next[key] = noteInput.trim();
      return { ...s, extras: { ...s.extras, perChatNotes: next } };
    });
    store.showSnackbar("Private chat note saved");
  };

  const setTtl = (ms: number) => {
    void store.updateSettings((s) => ({
      ...s,
      extras: { ...s.extras, perChatTtlMs: { ...s.extras.perChatTtlMs, [key]: ms } },
    }));
  };

  const toggleLabelForChat = async (labelId: number) => {
    const nextLabels = state.labels.map((l) => {
      if (l.id !== labelId) return l;
      const has = l.conversations.includes(key);
      return {
        ...l,
        conversations: has ? l.conversations.filter((c) => c !== key) : [...l.conversations, key],
      };
    });
    await store.client.putLabels(nextLabels).catch(() => {});
    await store.refreshAllData();
  };

  const exportChat = async () => {
    const fmt = state.settings.extras.defaultExportFormat || "html";
    try {
      await store.client.chatExport({
        kind: thread.kind,
        id: thread.id,
        threadName: thread.name,
        format: fmt,
        destPath: `${thread.name.replace(/[^\w\-]+/g, "_")}.${fmt}`,
      });
      store.showSnackbar(`Exported chat as .${fmt}`);
    } catch (e) {
      store.showSnackbar(e instanceof Error ? e.message : "Export failed");
    }
  };

  return (
    <aside class="info-pane">
      {/* Header */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          padding: "12px 14px",
          borderBottom: "1px solid color-mix(in srgb, var(--md-outline-variant) 45%, transparent)",
        }}
      >
        <span class="t-title-md">Chat Info</span>
        <button type="button" class="m3-icon-btn" aria-label="Close info" onClick={onClose}>
          <Icon name="close" size={20} />
        </button>
      </div>

      {/* Profile Header */}
      <div
        style={{
          padding: "20px 16px 14px",
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          textAlign: "center",
          gap: "8px",
        }}
      >
        <Avatar name={thread.name} url={thread.avatar} avatarKey={key} isGroup={isGroup} size={72} />
        <div class="t-title-lg">{thread.name}</div>
        <div style={{ display: "flex", gap: "8px", marginTop: "6px" }}>
          {!isGroup && (
            <button
              type="button"
              class="m3-icon-btn active"
              title="Voice call"
              onClick={() => void store.startCall(thread.id, false)}
            >
              <Icon name="call" size={18} />
            </button>
          )}
          <button
            type="button"
            class={`m3-icon-btn${thread.pinned ? " active" : ""}`}
            title={thread.pinned ? "Unpin" : "Pin"}
            onClick={() =>
              void store.client.setPinned(thread.kind, thread.id, !thread.pinned).then(() => store.refreshAllData())
            }
          >
            <Icon name="pin" size={18} />
          </button>
          <button
            type="button"
            class={`m3-icon-btn${thread.mutedUntil != null ? " active" : ""}`}
            title={thread.mutedUntil != null ? "Unmute" : "Mute"}
            onClick={() =>
              void store.client
                .setMuted(thread.kind, thread.id, thread.mutedUntil != null ? null : "forever")
                .then(() => store.refreshAllData())
            }
          >
            <Icon name={thread.mutedUntil != null ? "unmute" : "mute"} size={18} />
          </button>
          <button type="button" class="m3-icon-btn" title="Export chat" onClick={() => void exportChat()}>
            <Icon name="download" size={18} />
          </button>
        </div>
      </div>

      <div style={{ padding: "0 14px 24px", display: "flex", flexDirection: "column", gap: "14px" }}>
        {/* Per-chat Accent Swatch Picker */}
        <div>
          <SectionHeader text="Chat accent" accent />
          <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", padding: "4px 6px" }}>
            <button
              type="button"
              class={`m3-chip${currentAccent === null ? " selected" : ""}`}
              onClick={() => setPerChatAccent(null)}
            >
              Default
            </button>
            {ACCENT_ORDER.map((id) => {
              const p = ACCENT_PALETTES[id];
              return (
                <button
                  key={id}
                  type="button"
                  class={`accent-swatch${currentAccent === id ? " selected" : ""}`}
                  style={{ background: p.swatch, width: "28px", height: "28px" }}
                  title={p.label}
                  onClick={() => setPerChatAccent(id)}
                >
                  {currentAccent === id && <Icon name="check" size={14} color="#fff" />}
                </button>
              );
            })}
          </div>
        </div>

        {/* Per-chat Wallpaper */}
        <div>
          <SectionHeader text="Wallpaper" accent />
          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px", padding: "0 6px" }}>
            {WALLPAPERS.map((wp) => (
              <button
                key={wp.id}
                type="button"
                class={`m3-chip${currentWallpaper === wp.id ? " selected" : ""}`}
                onClick={() => setPerChatWallpaper(wp.id)}
              >
                {wp.label}
              </button>
            ))}
          </div>
        </div>

        {/* Disappearing TTL */}
        <div>
          <SectionHeader text="Disappearing messages" accent />
          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px", padding: "0 6px" }}>
            {TTL_OPTIONS.map((opt) => (
              <button
                key={opt.label}
                type="button"
                class={`m3-chip${currentTtl === opt.ms ? " selected" : ""}`}
                onClick={() => setTtl(opt.ms)}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </div>

        {/* Labels */}
        {state.labels.length > 0 && (
          <div>
            <SectionHeader text="Labels" accent />
            <div style={{ display: "flex", flexWrap: "wrap", gap: "6px", padding: "0 6px" }}>
              {state.labels.map((lbl) => {
                const assigned = lbl.conversations.includes(key);
                return (
                  <button
                    key={lbl.id}
                    type="button"
                    class={`m3-chip${assigned ? " selected" : ""}`}
                    onClick={() => void toggleLabelForChat(lbl.id)}
                  >
                    {lbl.color && <span class="m3-chip-dot" style={{ background: lbl.color }} />}
                    {lbl.text}
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {/* Private Note */}
        <div>
          <SectionHeader text="Private note (local only)" accent />
          <textarea
            class="m3-input"
            rows={2}
            placeholder="Add a private reminder note for this chat…"
            value={noteInput}
            onInput={(e) => setNoteInput((e.target as HTMLTextAreaElement).value)}
          />
          <button
            type="button"
            class="m3-btn m3-btn-tonal"
            style={{ marginTop: "6px", padding: "6px 14px", fontSize: "13px" }}
            onClick={savePrivateNote}
          >
            Save note
          </button>
        </div>

        {/* Shared Media Grid */}
        <div>
          <SectionHeader text={`Shared media (${sharedMedia.length})`} accent />
          {sharedMedia.length === 0 ? (
            <div class="t-body-sm t-muted" style={{ padding: "0 6px" }}>
              No photos or videos in loaded history yet.
            </div>
          ) : (
            <div style={{ display: "grid", gridTemplateColumns: "repeat(3, 1fr)", gap: "6px" }}>
              {sharedMedia.slice(0, 9).map((m) => (
                <div
                  key={m.id}
                  style={{
                    aspectRatio: "1",
                    borderRadius: "10px",
                    overflow: "hidden",
                    background: "var(--md-surface-container-high)",
                  }}
                >
                  {m.attachment?.thumb || m.attachment?.href ? (
                    <img
                      src={m.attachment.thumb || m.attachment.href || ""}
                      alt=""
                      style={{ width: "100%", height: "100%", objectFit: "cover" }}
                    />
                  ) : (
                    <div style={{ width: "100%", height: "100%", display: "flex", alignItems: "center", justifyContent: "center" }}>
                      <Icon name="photo" size={20} />
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>

        {/* Group Management vs 1:1 Management */}
        {isGroup ? (
          <>
            <div>
              <SectionHeader text="Group settings" accent />
              <div style={{ display: "flex", gap: "6px", marginBottom: "10px" }}>
                <input
                  type="text"
                  class="m3-input"
                  value={groupNameInput}
                  onInput={(e) => setGroupNameInput((e.target as HTMLInputElement).value)}
                />
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  onClick={() =>
                    void store.client
                      .renameGroup(thread.id, groupNameInput)
                      .then(() => {
                        store.showSnackbar("Group renamed");
                        return store.refreshAllData();
                      })
                  }
                >
                  Rename
                </button>
              </div>

              <ExpressiveSettingsGroup>
                <SettingsRow
                  title="Group invite link"
                  subtitle={groupLink?.enabled ? groupLink.link || "Enabled" : "Disabled"}
                  leading={<Icon name="link" size={20} />}
                  onClick={() => {
                    if (groupLink?.enabled && groupLink.link) {
                      void navigator.clipboard?.writeText(groupLink.link);
                      store.showSnackbar("Copied invite link");
                    } else {
                      void store.client.enableGroupLink(thread.id).then(setGroupLink);
                    }
                  }}
                />
                <SettingsRow
                  title="Leave group"
                  subtitle="You will stop receiving messages from this group"
                  leading={<Icon name="logout" size={20} color="var(--md-error)" />}
                  onClick={() => {
                    if (window.confirm(`Leave "${thread.name}"?`)) {
                      void store.client.leaveGroup(thread.id).then(() => {
                        void store.openThread(null);
                        return store.refreshAllData();
                      });
                    }
                  }}
                />
              </ExpressiveSettingsGroup>
            </div>

            {/* Group Board Notes */}
            <div>
              <SectionHeader text="Group board notes" accent />
              <div style={{ display: "flex", gap: "6px", marginBottom: "8px" }}>
                <input
                  type="text"
                  class="m3-input"
                  placeholder="New board note…"
                  value={newBoardNote}
                  onInput={(e) => setNewBoardNote((e.target as HTMLInputElement).value)}
                />
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  disabled={!newBoardNote.trim()}
                  onClick={async () => {
                    const item = await store.client.createGroupNote(thread.id, newBoardNote.trim(), true);
                    setBoardItems((prev) => [item, ...prev]);
                    setNewBoardNote("");
                  }}
                >
                  Add
                </button>
              </div>
              {boardItems.map((b) => (
                <div
                  key={b.id}
                  style={{
                    padding: "8px 12px",
                    borderRadius: "12px",
                    background: "var(--md-surface-container-low)",
                    marginBottom: "6px",
                  }}
                  class="t-body-sm"
                >
                  {b.pinned && "📌 "}
                  {b.title}
                </div>
              ))}
            </div>

            {/* Group Members */}
            <div>
              <SectionHeader text={`Members (${details?.members?.length ?? 0})`} accent />
              <div style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
                {(details?.members ?? []).map((m) => (
                  <div
                    key={m.id}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: "10px",
                      padding: "6px 8px",
                      borderRadius: "12px",
                    }}
                  >
                    <Avatar name={m.name} avatarKey={`user:${m.id}`} size={32} />
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <div class="t-body-md">{m.name}</div>
                      {(m.isAdmin || m.isDeputy) && (
                        <div class="t-label-sm" style={{ color: "var(--md-primary)" }}>
                          {m.isAdmin ? "Admin" : "Deputy"}
                        </div>
                      )}
                    </div>
                    {!m.isAdmin && m.id !== state.status.ownId && (
                      <button
                        type="button"
                        class="m3-icon-btn"
                        title={m.isDeputy ? "Remove deputy" : "Promote to deputy"}
                        onClick={() =>
                          void (m.isDeputy
                            ? store.client.removeGroupDeputy(thread.id, m.id)
                            : store.client.addGroupDeputy(thread.id, m.id)
                          ).then(() => store.showSnackbar("Updated member role"))
                        }
                      >
                        <Icon name="shield" size={16} />
                      </button>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </>
        ) : (
          <div>
            <SectionHeader text="Contact actions" accent />
            <div style={{ display: "flex", gap: "6px", marginBottom: "10px" }}>
              <input
                type="text"
                class="m3-input"
                placeholder="Alias / nickname…"
                value={aliasInput}
                onInput={(e) => setAliasInput((e.target as HTMLInputElement).value)}
              />
              <button
                type="button"
                class="m3-btn m3-btn-tonal"
                onClick={() =>
                  void store.client
                    .setFriendAlias(thread.id, aliasInput)
                    .then(() => store.showSnackbar("Alias updated"))
                }
              >
                Save
              </button>
            </div>
            <ExpressiveSettingsGroup>
              <SettingsRow
                title="Block user"
                subtitle="Stop receiving messages and calls from this person"
                leading={<Icon name="block" size={20} color="var(--md-error)" />}
                onClick={() => {
                  if (window.confirm(`Block ${thread.name}?`)) {
                    void store.client
                      .blockUser(thread.id)
                      .then(() => store.showSnackbar("User blocked"));
                  }
                }}
              />
              <SettingsRow
                title="Remove friend"
                leading={<Icon name="delete" size={20} color="var(--md-error)" />}
                onClick={() => {
                  if (window.confirm(`Remove ${thread.name} from friends?`)) {
                    void store.client
                      .removeFriend(thread.id)
                      .then(() => store.showSnackbar("Removed from friends"));
                  }
                }}
              />
            </ExpressiveSettingsGroup>
          </div>
        )}
      </div>
    </aside>
  );
}
