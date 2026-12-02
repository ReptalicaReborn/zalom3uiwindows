/**
 * Typed ApiClient wrapping all endpoints from `zalom3ui/rust/zalo-server/src/dispatch.rs`
 * plus Tauri desktop host operations.
 */

import type {
  AppSettings,
  BoardItem,
  ChatLabel,
  ChatReminder,
  CorePrefs,
  CreatePollRequest,
  CurrentCall,
  FoundUser,
  FriendRequest,
  GroupLinkInfo,
  HistorySyncStatus,
  LabelsPayload,
  Mention,
  MessageSearchHit,
  Person,
  PollDetail,
  RelayStatus,
  ScheduledMessage,
  SessionStatus,
  StickerInfo,
  ThreadDetails,
  ThreadKind,
  ThreadMessagesResponse,
  ThreadRef,
  ThreadSummary,
} from "../state/models";
import { decodeUtf8, encodeUtf8, type Transport } from "./transport";

export class ApiError extends Error {
  readonly status: number;
  constructor(status: number, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
  }
}

export class ApiClient {
  private transport: Transport;

  constructor(transport: Transport) {
    this.transport = transport;
  }

  getTransport(): Transport {
    return this.transport;
  }

  setTransport(transport: Transport): void {
    this.transport = transport;
  }

  private async json<T>(
    method: string,
    pathAndQuery: string,
    body?: unknown,
  ): Promise<T> {
    const res = await this.transport.request({
      method,
      pathAndQuery,
      contentType: body !== undefined ? "application/json" : undefined,
      bodyBytes: body !== undefined ? encodeUtf8(JSON.stringify(body)) : undefined,
    });
    const text = res.bodyBytes.length > 0 ? decodeUtf8(res.bodyBytes) : "";
    if (res.status < 200 || res.status >= 300) {
      let msg = text || `HTTP ${res.status}`;
      try {
        const parsed = JSON.parse(text) as { error?: string };
        if (parsed.error) msg = parsed.error;
      } catch {
        // plain text error
      }
      throw new ApiError(res.status, msg);
    }
    if (!text) return undefined as T;
    return JSON.parse(text) as T;
  }

  private async text(method: string, pathAndQuery: string): Promise<string> {
    const res = await this.transport.request({ method, pathAndQuery });
    const out = decodeUtf8(res.bodyBytes);
    if (res.status < 200 || res.status >= 300) {
      throw new ApiError(res.status, out || `HTTP ${res.status}`);
    }
    return out;
  }

  // ---- Session & auth ----

  getStatus(): Promise<SessionStatus> {
    return this.json("GET", "/api/status");
  }

  startQrLogin(): Promise<SessionStatus> {
    return this.json("POST", "/api/login");
  }

  retryNow(): Promise<SessionStatus> {
    return this.json("POST", "/api/retry");
  }

  logout(): Promise<SessionStatus> {
    return this.json("POST", "/api/logout");
  }

  reconnect(): Promise<SessionStatus> {
    return this.json("POST", "/api/reconnect");
  }

  pauseListener(): Promise<SessionStatus> {
    return this.json("POST", "/api/listener/pause");
  }

  resumeListener(): Promise<SessionStatus> {
    return this.json("POST", "/api/listener/resume");
  }

  getPrefs(): Promise<CorePrefs> {
    return this.json("GET", "/api/prefs");
  }

  updatePrefs(prefs: Partial<CorePrefs>): Promise<CorePrefs> {
    return this.json("PUT", "/api/prefs", prefs);
  }

  // ---- Conversations ----

  listThreads(): Promise<ThreadSummary[]> {
    return this.json("GET", "/api/threads");
  }

  deleteThread(kind: ThreadKind, id: string): Promise<void> {
    return this.json("DELETE", `/api/threads/${kind}/${encodeURIComponent(id)}`);
  }

  getThreadInfo(kind: ThreadKind, id: string): Promise<ThreadDetails> {
    return this.json("GET", `/api/threads/${kind}/${encodeURIComponent(id)}/info`);
  }

  markRead(kind: ThreadKind, id: string): Promise<void> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/read`);
  }

  markUnread(kind: ThreadKind, id: string): Promise<void> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/unread`);
  }

  setPinned(kind: ThreadKind, id: string, pinned: boolean): Promise<void> {
    return this.json("PUT", `/api/threads/${kind}/${encodeURIComponent(id)}/pin`, { pinned });
  }

  setMuted(
    kind: ThreadKind,
    id: string,
    duration: "1h" | "4h" | "8am" | "forever" | null,
  ): Promise<void> {
    return this.json("PUT", `/api/threads/${kind}/${encodeURIComponent(id)}/mute`, { duration });
  }

  sendTyping(kind: ThreadKind, id: string): Promise<void> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/typing`);
  }

  // ---- Labels ----

  getLabels(): Promise<LabelsPayload> {
    return this.json("GET", "/api/labels");
  }

  putLabels(labels: ChatLabel[], version?: number): Promise<LabelsPayload> {
    return this.json("PUT", "/api/labels", { labels, version });
  }

  // ---- Messages & Attachments ----

  getMessages(
    kind: ThreadKind,
    id: string,
    opts?: { before?: number; limit?: number },
  ): Promise<ThreadMessagesResponse> {
    const q = new URLSearchParams();
    if (opts?.before != null) q.set("before", String(opts.before));
    if (opts?.limit != null) q.set("limit", String(opts.limit));
    const qs = q.toString() ? `?${q.toString()}` : "";
    return this.json("GET", `/api/threads/${kind}/${encodeURIComponent(id)}/messages${qs}`);
  }

  sendMessage(
    kind: ThreadKind,
    id: string,
    payload: { text: string; quoteId?: string; mentions?: Mention[]; ttl?: number },
  ): Promise<{ msgId: string }> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/messages`, payload);
  }

  async uploadAttachment(
    kind: ThreadKind,
    id: string,
    file: {
      name: string;
      bytes: Uint8Array;
      contentType?: string;
      width?: number;
      height?: number;
      durationMs?: number;
      thumbSize?: number;
    },
  ): Promise<{ msgIds: string[] }> {
    const q = new URLSearchParams({ name: file.name });
    if (file.width) q.set("width", String(file.width));
    if (file.height) q.set("height", String(file.height));
    if (file.durationMs) q.set("durationMs", String(file.durationMs));
    if (file.thumbSize) q.set("thumbSize", String(file.thumbSize));

    const pathAndQuery = `/api/threads/${kind}/${encodeURIComponent(id)}/attachments?${q.toString()}`;
    let filePath: string | undefined;
    if (this.transport.kind === "tauri" && file.bytes.byteLength > 256 * 1024) {
      filePath = await this.transport.saveTempBytes(file.name, file.bytes);
    }

    const res = await this.transport.request({
      method: "POST",
      pathAndQuery,
      contentType: file.contentType ?? "application/octet-stream",
      bodyBytes: filePath ? undefined : file.bytes,
      filePath,
    });
    const text = decodeUtf8(res.bodyBytes);
    if (res.status < 200 || res.status >= 300) {
      throw new ApiError(res.status, text || `Upload failed (${res.status})`);
    }
    return text ? (JSON.parse(text) as { msgIds: string[] }) : { msgIds: [] };
  }

  async uploadVoice(
    kind: ThreadKind,
    id: string,
    name: string,
    bytes: Uint8Array,
    contentType = "audio/webm",
  ): Promise<void> {
    const q = new URLSearchParams({ name });
    const res = await this.transport.request({
      method: "POST",
      pathAndQuery: `/api/threads/${kind}/${encodeURIComponent(id)}/voice?${q.toString()}`,
      contentType,
      bodyBytes: bytes,
    });
    if (res.status < 200 || res.status >= 300) {
      throw new ApiError(res.status, decodeUtf8(res.bodyBytes) || "Voice upload failed");
    }
  }

  sendCard(
    kind: ThreadKind,
    id: string,
    userId: string,
    phone?: string,
    ttl?: number,
  ): Promise<void> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/card`, {
      userId,
      phone,
      ttl,
    });
  }

  sendLink(
    kind: ThreadKind,
    id: string,
    link: string,
    message?: string,
    ttl?: number,
  ): Promise<void> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/link`, {
      link,
      message,
      ttl,
    });
  }

  sendSticker(kind: ThreadKind, id: string, stickerId: number): Promise<void> {
    return this.json("POST", `/api/threads/${kind}/${encodeURIComponent(id)}/stickers`, {
      id: stickerId,
    });
  }

  deleteMessage(kind: ThreadKind, id: string, msgId: string): Promise<void> {
    return this.json(
      "DELETE",
      `/api/threads/${kind}/${encodeURIComponent(id)}/messages/${encodeURIComponent(msgId)}`,
    );
  }

  setReaction(
    kind: ThreadKind,
    id: string,
    msgId: string,
    reaction: string | null,
    custom = false,
  ): Promise<void> {
    return this.json(
      "PUT",
      `/api/threads/${kind}/${encodeURIComponent(id)}/messages/${encodeURIComponent(msgId)}/reaction`,
      { reaction, custom },
    );
  }

  recallMessage(kind: ThreadKind, id: string, msgId: string): Promise<void> {
    return this.json(
      "POST",
      `/api/threads/${kind}/${encodeURIComponent(id)}/messages/${encodeURIComponent(msgId)}/recall`,
    );
  }

  forwardMessage(
    kind: ThreadKind,
    id: string,
    msgId: string,
    to: ThreadRef[],
  ): Promise<void> {
    return this.json(
      "POST",
      `/api/threads/${kind}/${encodeURIComponent(id)}/messages/${encodeURIComponent(msgId)}/forward`,
      { to },
    );
  }

  searchMessages(q: string, limit = 50): Promise<{ results: MessageSearchHit[] }> {
    const qs = new URLSearchParams({ q, limit: String(limit) }).toString();
    return this.json("GET", `/api/search?${qs}`);
  }

  searchStickers(q: string): Promise<StickerInfo[]> {
    const qs = new URLSearchParams({ q }).toString();
    return this.json("GET", `/api/stickers?${qs}`);
  }

  // ---- Friends & Users ----

  listFriends(): Promise<Person[]> {
    return this.json("GET", "/api/friends");
  }

  removeFriend(userId: string): Promise<void> {
    return this.json("DELETE", `/api/friends/${encodeURIComponent(userId)}`);
  }

  setFriendAlias(userId: string, alias: string): Promise<void> {
    return this.json("PUT", `/api/friends/${encodeURIComponent(userId)}/alias`, { alias });
  }

  removeFriendAlias(userId: string): Promise<void> {
    return this.json("DELETE", `/api/friends/${encodeURIComponent(userId)}/alias`);
  }

  findUserByPhone(phone: string): Promise<FoundUser> {
    const qs = new URLSearchParams({ phone }).toString();
    return this.json("GET", `/api/users/find?${qs}`);
  }

  blockUser(userId: string): Promise<void> {
    return this.json("POST", `/api/users/${encodeURIComponent(userId)}/block`);
  }

  unblockUser(userId: string): Promise<void> {
    return this.json("DELETE", `/api/users/${encodeURIComponent(userId)}/block`);
  }

  listFriendRequests(): Promise<FriendRequest[]> {
    return this.json("GET", "/api/friend-requests");
  }

  sendFriendRequest(userId: string, message = ""): Promise<void> {
    return this.json("POST", "/api/friend-requests", { userId, message });
  }

  acceptFriendRequest(userId: string): Promise<void> {
    return this.json("POST", `/api/friend-requests/${encodeURIComponent(userId)}/accept`);
  }

  rejectFriendRequest(userId: string): Promise<void> {
    return this.json("POST", `/api/friend-requests/${encodeURIComponent(userId)}/reject`);
  }

  // ---- Groups ----

  createGroup(name: string, members: string[]): Promise<{ groupId: string; failed: string[] }> {
    return this.json("POST", "/api/groups", { name, members });
  }

  joinGroupLink(link: string): Promise<{ groupId?: string }> {
    return this.json("POST", "/api/groups/join-link", { link });
  }

  getGroupLink(groupId: string): Promise<GroupLinkInfo> {
    return this.json("GET", `/api/groups/${encodeURIComponent(groupId)}/link`);
  }

  enableGroupLink(groupId: string): Promise<GroupLinkInfo> {
    return this.json("POST", `/api/groups/${encodeURIComponent(groupId)}/link`);
  }

  disableGroupLink(groupId: string): Promise<void> {
    return this.json("DELETE", `/api/groups/${encodeURIComponent(groupId)}/link`);
  }

  addGroupMembers(groupId: string, members: string[]): Promise<{ failed: string[] }> {
    return this.json("POST", `/api/groups/${encodeURIComponent(groupId)}/members`, { members });
  }

  removeGroupMember(groupId: string, userId: string): Promise<void> {
    return this.json(
      "DELETE",
      `/api/groups/${encodeURIComponent(groupId)}/members/${encodeURIComponent(userId)}`,
    );
  }

  addGroupDeputy(groupId: string, userId: string): Promise<void> {
    return this.json(
      "POST",
      `/api/groups/${encodeURIComponent(groupId)}/deputies/${encodeURIComponent(userId)}`,
    );
  }

  removeGroupDeputy(groupId: string, userId: string): Promise<void> {
    return this.json(
      "DELETE",
      `/api/groups/${encodeURIComponent(groupId)}/deputies/${encodeURIComponent(userId)}`,
    );
  }

  getGroupBoard(groupId: string): Promise<{ items: BoardItem[] }> {
    return this.json("GET", `/api/groups/${encodeURIComponent(groupId)}/board`);
  }

  createGroupNote(groupId: string, title: string, pin = false): Promise<BoardItem> {
    return this.json("POST", `/api/groups/${encodeURIComponent(groupId)}/notes`, { title, pin });
  }

  renameGroup(groupId: string, name: string): Promise<void> {
    return this.json("PUT", `/api/groups/${encodeURIComponent(groupId)}/name`, { name });
  }

  leaveGroup(groupId: string, silent = false): Promise<void> {
    return this.json("POST", `/api/groups/${encodeURIComponent(groupId)}/leave`, { silent });
  }

  // ---- Polls ----

  createPoll(groupId: string, req: CreatePollRequest): Promise<PollDetail> {
    return this.json("POST", `/api/groups/${encodeURIComponent(groupId)}/polls`, req);
  }

  getPoll(pollId: number): Promise<PollDetail> {
    return this.json("GET", `/api/polls/${pollId}`);
  }

  votePoll(pollId: number, optionIds: number[]): Promise<PollDetail> {
    return this.json("POST", `/api/polls/${pollId}/vote`, { optionIds });
  }

  addPollOptions(pollId: number, options: string[]): Promise<PollDetail> {
    return this.json("POST", `/api/polls/${pollId}/options`, { options });
  }

  lockPoll(pollId: number): Promise<PollDetail> {
    return this.json("POST", `/api/polls/${pollId}/lock`);
  }

  // ---- Calls ----

  getCurrentCall(): Promise<CurrentCall | null> {
    return this.json<CurrentCall>("GET", "/api/calls/current").catch((err) => {
      if (err instanceof ApiError && err.status === 404) return null;
      throw err;
    });
  }

  startCall(userId: string, video: boolean): Promise<CurrentCall> {
    return this.json("POST", "/api/calls/start", { userId, video });
  }

  hangupCall(): Promise<void> {
    return this.json("POST", "/api/calls/hangup");
  }

  setCallMuted(muted: boolean): Promise<void> {
    return this.json("POST", "/api/calls/mute", { muted });
  }

  setCallCamera(on: boolean): Promise<void> {
    return this.json("POST", "/api/calls/camera", { on });
  }

  answerCall(callId: string): Promise<void> {
    return this.json("POST", `/api/calls/${encodeURIComponent(callId)}/answer`);
  }

  declineCall(callId: string): Promise<void> {
    return this.json("POST", `/api/calls/${encodeURIComponent(callId)}/decline`);
  }

  // ---- History Sync ----

  getHistorySyncStatus(): Promise<HistorySyncStatus> {
    return this.json("GET", "/api/history-sync/status");
  }

  startHistorySync(): Promise<HistorySyncStatus> {
    return this.json("POST", "/api/history-sync/start");
  }

  cancelHistorySync(): Promise<HistorySyncStatus> {
    return this.json("POST", "/api/history-sync/cancel");
  }

  // ---- Debug Logs ----

  getReplayLog(): Promise<string> {
    return this.text("GET", "/api/debug/replay-log");
  }
  clearReplayLog(): Promise<void> {
    return this.json("DELETE", "/api/debug/replay-log");
  }
  getSocketLog(): Promise<string> {
    return this.text("GET", "/api/debug/socket-log");
  }
  clearSocketLog(): Promise<void> {
    return this.json("DELETE", "/api/debug/socket-log");
  }
  getCallLog(): Promise<string> {
    return this.text("GET", "/api/debug/call-log");
  }
  clearCallLog(): Promise<void> {
    return this.json("DELETE", "/api/debug/call-log");
  }
  getReplayMode(): Promise<{ mode: "null" | "newest" | "page" }> {
    return this.json("GET", "/api/debug/replay-mode");
  }
  setReplayMode(mode: "null" | "newest" | "page"): Promise<{ mode: string }> {
    return this.json("PUT", "/api/debug/replay-mode", { mode });
  }

  // ---- Host pass-through helpers ----

  loadSettings(): Promise<AppSettings> {
    return this.transport.loadSettings();
  }
  saveSettings(settings: AppSettings): Promise<void> {
    return this.transport.saveSettings(settings);
  }
  getSystemAccent(): Promise<string | null> {
    return this.transport.getSystemAccent();
  }
  getStartupLog(): Promise<string> {
    return this.transport.getStartupLog();
  }
  setPresence(kind: ThreadKind | null, id: string | null): Promise<void> {
    return this.transport.setPresence(kind, id);
  }
  relayGetStatus(): Promise<RelayStatus> {
    return this.transport.relayGetStatus();
  }
  relayConfigure(cfg: {
    enabled: boolean;
    host: string;
    port: number;
    customUrl?: string;
    regenerateToken?: boolean;
  }): Promise<RelayStatus> {
    return this.transport.relayConfigure(cfg);
  }
  relayGetQr(url: string): Promise<{ pairingUri: string; qrSvg: string }> {
    return this.transport.relayGetQr(url);
  }
  scheduledList(): Promise<ScheduledMessage[]> {
    return this.transport.scheduledList();
  }
  scheduledAdd(item: ScheduledMessage): Promise<void> {
    return this.transport.scheduledAdd(item);
  }
  scheduledRemove(id: string): Promise<void> {
    return this.transport.scheduledRemove(id);
  }
  remindersList(): Promise<ChatReminder[]> {
    return this.transport.remindersList();
  }
  remindersAdd(item: ChatReminder): Promise<void> {
    return this.transport.remindersAdd(item);
  }
  remindersRemove(id: string): Promise<void> {
    return this.transport.remindersRemove(id);
  }
  backupExport(password: string, destPath: string): Promise<void> {
    return this.transport.backupExport(password, destPath);
  }
  backupRestore(password: string, srcPath: string): Promise<void> {
    return this.transport.backupRestore(password, srcPath);
  }
  chatExport(params: {
    kind: ThreadKind;
    id: string;
    threadName: string;
    format: "txt" | "html" | "json";
    destPath: string;
  }): Promise<void> {
    return this.transport.chatExport(params);
  }
}
