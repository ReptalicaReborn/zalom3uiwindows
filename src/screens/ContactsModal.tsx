/**
 * M3E ContactsModal: Friends list, Friend Requests (accept/reject), Find by Phone,
 * Create Group, and Join by Group Link.
 */
import { useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { Avatar, ConnectedButtonGroup, M3Dialog, SearchPill } from "../components/M3EPrimitives";
import type { FoundUser } from "../state/models";
import type { AppStore, StoreState } from "../state/store";
import { foldForSearch } from "../utils/format";

type Tab = "friends" | "requests" | "find" | "group";

export function ContactsModal({
  store,
  state,
  onClose,
}: {
  store: AppStore;
  state: StoreState;
  onClose: () => void;
}) {
  const [tab, setTab] = useState<Tab>("friends");
  const [query, setQuery] = useState("");
  const [phone, setPhone] = useState("");
  const [found, setFound] = useState<FoundUser | null>(null);
  const [findError, setFindError] = useState<string | null>(null);
  const [groupName, setGroupName] = useState("");
  const [groupMembers, setGroupMembers] = useState<string[]>([]);
  const [joinLink, setJoinLink] = useState("");

  const filteredFriends = state.friends.filter((f) =>
    foldForSearch(f.name).includes(foldForSearch(query.trim())),
  );

  const handleFind = async () => {
    setFindError(null);
    setFound(null);
    try {
      const user = await store.client.findUserByPhone(phone.trim());
      setFound(user);
    } catch (e) {
      setFindError(e instanceof Error ? e.message : "User not found");
    }
  };

  const handleCreateGroup = async () => {
    if (groupMembers.length === 0) return;
    try {
      const res = await store.client.createGroup(groupName.trim() || "New Group", groupMembers);
      await store.refreshAllData();
      await store.openThread({ kind: "group", id: res.groupId });
      onClose();
    } catch (e) {
      store.showSnackbar(e instanceof Error ? e.message : "Could not create group");
    }
  };

  return (
    <M3Dialog title="Contacts & Groups" wide onClose={onClose}>
      <div style={{ marginBottom: "14px" }}>
        <ConnectedButtonGroup
          value={tab}
          onChange={setTab}
          options={[
            { value: "friends", label: "Friends", badge: state.friends.length },
            { value: "requests", label: "Requests", badge: state.friendRequests.length },
            { value: "find", label: "Find / Join" },
            { value: "group", label: "New Group" },
          ]}
        />
      </div>

      {tab === "friends" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
          <SearchPill value={query} onInput={setQuery} placeholder="Search friends…" />
          <div style={{ display: "flex", flexDirection: "column", gap: "4px" }}>
            {filteredFriends.map((f) => (
              <div
                key={f.id}
                class="thread-row"
                onClick={() => {
                  void store.openThread({ kind: "user", id: f.id });
                  onClose();
                }}
              >
                <Avatar name={f.name} url={f.avatar} avatarKey={`user:${f.id}`} size={40} />
                <span class="t-title-sm" style={{ flex: 1 }}>
                  {f.name}
                </span>
                <Icon name="chevron_right" size={18} color="var(--md-on-surface-variant)" />
              </div>
            ))}
            {filteredFriends.length === 0 && (
              <div class="t-body-md t-muted" style={{ textAlign: "center", padding: "24px" }}>
                No matching friends
              </div>
            )}
          </div>
        </div>
      )}

      {tab === "requests" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
          {state.friendRequests.length === 0 ? (
            <div class="t-body-md t-muted" style={{ textAlign: "center", padding: "28px" }}>
              No pending friend requests
            </div>
          ) : (
            state.friendRequests.map((req) => (
              <div
                key={req.id}
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: "12px",
                  padding: "12px",
                  borderRadius: "18px",
                  background: "var(--md-surface-container-low)",
                }}
              >
                <Avatar name={req.name} url={req.avatar} avatarKey={`user:${req.id}`} size={44} />
                <div style={{ flex: 1, minWidth: 0 }}>
                  <div class="t-title-sm">{req.name}</div>
                  {req.message && <div class="t-body-sm t-muted">{req.message}</div>}
                </div>
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  onClick={() =>
                    void store.client.rejectFriendRequest(req.id).then(() => store.refreshAllData())
                  }
                >
                  Decline
                </button>
                <button
                  type="button"
                  class="m3-btn m3-btn-filled"
                  onClick={() =>
                    void store.client
                      .acceptFriendRequest(req.id)
                      .then(() => {
                        store.showSnackbar(`Accepted ${req.name}`);
                        return store.refreshAllData();
                      })
                  }
                >
                  Accept
                </button>
              </div>
            ))
          )}
        </div>
      )}

      {tab === "find" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "16px" }}>
          <div>
            <div class="t-title-sm" style={{ marginBottom: "8px" }}>
              Find person by phone number
            </div>
            <div style={{ display: "flex", gap: "8px" }}>
              <input
                type="tel"
                class="m3-input"
                placeholder="e.g. 0912345678 or +84912345678"
                value={phone}
                onInput={(e) => setPhone((e.target as HTMLInputElement).value)}
              />
              <button
                type="button"
                class="m3-btn m3-btn-filled"
                disabled={!phone.trim()}
                onClick={() => void handleFind()}
              >
                Search
              </button>
            </div>
            {findError && (
              <div class="t-body-sm" style={{ color: "var(--md-error)", marginTop: "6px" }}>
                {findError}
              </div>
            )}
            {found && (
              <div
                style={{
                  marginTop: "10px",
                  padding: "12px",
                  borderRadius: "16px",
                  background: "var(--md-surface-container-low)",
                  display: "flex",
                  alignItems: "center",
                  gap: "12px",
                }}
              >
                <Avatar name={found.name} url={found.avatar} avatarKey={`user:${found.id}`} size={44} />
                <div style={{ flex: 1 }}>
                  <div class="t-title-sm">{found.name}</div>
                  <div class="t-body-sm t-muted">
                    {found.isFriend ? "Already friends" : found.requested ? "Request sent" : "Zalo user"}
                  </div>
                </div>
                {!found.isFriend && !found.requested && (
                  <button
                    type="button"
                    class="m3-btn m3-btn-filled"
                    onClick={() =>
                      void store.client
                        .sendFriendRequest(found.id, "Hi! Let's connect on Zalo.")
                        .then(() => {
                          store.showSnackbar("Friend request sent");
                          setFound({ ...found, requested: true });
                        })
                    }
                  >
                    Add friend
                  </button>
                )}
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  onClick={() => {
                    void store.openThread({ kind: "user", id: found.id });
                    onClose();
                  }}
                >
                  Chat
                </button>
              </div>
            )}
          </div>

          <div>
            <div class="t-title-sm" style={{ marginBottom: "8px" }}>
              Join group via invite link
            </div>
            <div style={{ display: "flex", gap: "8px" }}>
              <input
                type="url"
                class="m3-input"
                placeholder="https://zalo.me/g/…"
                value={joinLink}
                onInput={(e) => setJoinLink((e.target as HTMLInputElement).value)}
              />
              <button
                type="button"
                class="m3-btn m3-btn-tonal"
                disabled={!joinLink.trim()}
                onClick={async () => {
                  try {
                    const res = await store.client.joinGroupLink(joinLink.trim());
                    await store.refreshAllData();
                    if (res.groupId) await store.openThread({ kind: "group", id: res.groupId });
                    store.showSnackbar("Joined group");
                    onClose();
                  } catch (e) {
                    store.showSnackbar(e instanceof Error ? e.message : "Could not join group");
                  }
                }}
              >
                Join
              </button>
            </div>
          </div>
        </div>
      )}

      {tab === "group" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
          <input
            type="text"
            class="m3-input"
            placeholder="Group name…"
            value={groupName}
            onInput={(e) => setGroupName((e.target as HTMLInputElement).value)}
          />
          <div class="t-label-md t-muted">Select members ({groupMembers.length} selected)</div>
          <div style={{ maxHeight: "260px", overflowY: "auto", display: "flex", flexDirection: "column", gap: "4px" }}>
            {state.friends.map((f) => {
              const checked = groupMembers.includes(f.id);
              return (
                <label
                  key={f.id}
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
                      setGroupMembers((prev) =>
                        prev.includes(f.id) ? prev.filter((x) => x !== f.id) : [...prev, f.id],
                      )
                    }
                  />
                  <Avatar name={f.name} avatarKey={`user:${f.id}`} size={34} />
                  <span>{f.name}</span>
                </label>
              );
            })}
          </div>
          <div style={{ display: "flex", justifyContent: "flex-end" }}>
            <button
              type="button"
              class="m3-btn m3-btn-filled"
              disabled={groupMembers.length === 0}
              onClick={() => void handleCreateGroup()}
            >
              <Icon name="group_add" size={18} />
              Create group
            </button>
          </div>
        </div>
      )}
    </M3Dialog>
  );
}
