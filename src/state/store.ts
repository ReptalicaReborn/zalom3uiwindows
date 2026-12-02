/**
 * Reactive Preact state store for Zalỏ for Windows.
 * Manages session status, threads, messages, typing, uploads, polls, calls,
 * relay status, settings, drafts, snackbars, and server events.
 */

import { useEffect, useState } from "preact/hooks";
import { ApiClient } from "../api/client";
import {
  DemoTransport,
  HttpTransport,
  isTauriEnvironment,
  TauriTransport,
  type Transport,
} from "../api/transport";
import {
  defaultAppSettings,
  isSessionLoggedIn,
  threadKey,
  type AppSettings,
  type ChatLabel,
  type ChatMessage,
  type ChatReminder,
  type CurrentCall,
  type FriendRequest,
  type HistorySyncStatus,
  type IncomingCall,
  type Person,
  type PollDetail,
  type RelayStatus,
  type SavedMessage,
  type ScheduledMessage,
  type ServerEvent,
  type SessionStatus,
  type ThreadDetails,
  type ThreadKind,
  type ThreadRef,
  type ThreadSummary,
} from "./models";

export interface UploadProgressState {
  uploadId: string;
  sent: number;
  total: number;
}

export interface TypingState {
  uid: string;
  name: string;
  until: number;
}

export interface SnackbarState {
  id: number;
  message: string;
  actionLabel?: string;
  onAction?: () => void;
}

export type ActiveModal =
  | null
  | "settings"
  | "contacts"
  | "history_sync"
  | "saved_messages"
  | "create_poll";

export interface StoreState {
  booting: boolean;
  bootStartedAt: number;
  bootError: string | null;
  transportKind: "tauri" | "http" | "demo";
  status: SessionStatus;
  threads: ThreadSummary[];
  messagesByThread: Record<string, ChatMessage[]>;
  threadDetailsByKey: Record<string, ThreadDetails>;
  activeThread: ThreadRef | null;
  showChatInfo: boolean;
  draftsByThread: Record<string, string>;
  typingByThread: Record<string, TypingState>;
  uploadsByThread: Record<string, UploadProgressState>;
  pollsById: Record<number, PollDetail>;
  labels: ChatLabel[];
  friends: Person[];
  friendRequests: FriendRequest[];
  incomingCall: IncomingCall | null;
  currentCall: CurrentCall | null;
  callRecordingActive: boolean;
  historySync: HistorySyncStatus | null;
  relayStatus: RelayStatus | null;
  scheduledMessages: ScheduledMessage[];
  reminders: ChatReminder[];
  settings: AppSettings;
  systemAccent: string | null;
  systemPrefersDark: boolean;
  locked: boolean;
  activeModal: ActiveModal;
  settingsSection: string;
  snackbar: SnackbarState | null;
  jumpToMessageId: string | null;
  eventCount: number;
}

type Listener = () => void;

export function createDefaultTransport(): Transport {
  if (typeof window !== "undefined") {
    const params = new URLSearchParams(window.location.search);
    if (params.get("demo") === "1") {
      return new DemoTransport(params.get("loggedOut") === "1");
    }
    if (isTauriEnvironment()) {
      return new TauriTransport();
    }
  }
  return new DemoTransport(false);
}

export class AppStore {
  private state: StoreState;
  private listeners = new Set<Listener>();
  private unsubEvents: (() => void) | null = null;
  private snackTimer: ReturnType<typeof setTimeout> | null = null;
  private snackSeq = 1;
  readonly client: ApiClient;

  constructor(transport?: Transport) {
    const t = transport ?? createDefaultTransport();
    this.client = new ApiClient(t);
    const prefersDark =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-color-scheme: dark)").matches;

    this.state = {
      booting: true,
      bootStartedAt: Date.now(),
      bootError: null,
      transportKind: t.kind,
      status: { state: "logging_in" },
      threads: [],
      messagesByThread: {},
      threadDetailsByKey: {},
      activeThread: null,
      showChatInfo: false,
      draftsByThread: {},
      typingByThread: {},
      uploadsByThread: {},
      pollsById: {},
      labels: [],
      friends: [],
      friendRequests: [],
      incomingCall: null,
      currentCall: null,
      callRecordingActive: false,
      historySync: null,
      relayStatus: null,
      scheduledMessages: [],
      reminders: [],
      settings: defaultAppSettings(),
      systemAccent: null,
      systemPrefersDark: prefersDark,
      locked: false,
      activeModal: null,
      settingsSection: "appearance",
      snackbar: null,
      jumpToMessageId: null,
      eventCount: 0,
    };
  }

  getState(): StoreState {
    return this.state;
  }

  subscribe(fn: Listener): () => void {
    this.listeners.add(fn);
    return () => {
      this.listeners.delete(fn);
    };
  }

  private setState(patch: Partial<StoreState> | ((prev: StoreState) => Partial<StoreState>)): void {
    const delta = typeof patch === "function" ? patch(this.state) : patch;
    this.state = { ...this.state, ...delta };
    for (const fn of this.listeners) fn();
  }

  showSnackbar(message: string, actionLabel?: string, onAction?: () => void): void {
    if (this.snackTimer) clearTimeout(this.snackTimer);
    const id = ++this.snackSeq;
    this.setState({ snackbar: { id, message, actionLabel, onAction } });
    this.snackTimer = setTimeout(() => {
      if (this.state.snackbar?.id === id) {
        this.setState({ snackbar: null });
      }
    }, 3600);
  }

  dismissSnackbar(): void {
    if (this.snackTimer) clearTimeout(this.snackTimer);
    this.setState({ snackbar: null });
  }

  setSystemPrefersDark(dark: boolean): void {
    this.setState({ systemPrefersDark: dark });
  }

  setActiveModal(modal: ActiveModal, settingsSection?: string): void {
    this.setState({
      activeModal: modal,
      settingsSection: settingsSection ?? this.state.settingsSection,
    });
  }

  setSettingsSection(section: string): void {
    this.setState({ settingsSection: section });
  }

  setShowChatInfo(show: boolean): void {
    this.setState({ showChatInfo: show });
  }

  setDraft(key: string, value: string): void {
    this.setState((prev) => ({
      draftsByThread: { ...prev.draftsByThread, [key]: value },
    }));
  }

  unlock(): void {
    this.setState({ locked: false });
  }

  lockNow(): void {
    if (this.state.settings.security.appLockEnabled) {
      this.setState({ locked: true });
    }
  }

  async bootstrap(): Promise<void> {
    this.setState({ booting: true, bootStartedAt: Date.now(), bootError: null });
    try {
      const settings = await this.client.loadSettings();
      const systemAccent = await this.client.getSystemAccent();
      this.setState({
        settings,
        systemAccent,
        locked: settings.security.appLockEnabled && Boolean(settings.security.pinHash),
      });

      // Switch to HttpTransport if user configured remote server mode
      if (
        settings.connection.mode === "remote" &&
        this.client.getTransport().kind !== "demo" &&
        settings.connection.remoteUrl.trim()
      ) {
        const http = new HttpTransport(
          settings.connection.remoteUrl,
          settings.connection.remoteToken,
        );
        this.client.setTransport(http);
        this.setState({ transportKind: "http" });
      }

      await this.client.getTransport().start();

      this.unsubEvents?.();
      this.unsubEvents = await this.client.getTransport().subscribe({
        onServerEvent: (ev) => this.handleServerEvent(ev),
        onRelayStatus: (relayStatus) => this.setState({ relayStatus }),
        onOpenThread: (ref) => {
          void this.openThread(ref);
        },
        onCallIncomingWake: (payload) => {
          if (payload && typeof payload === "object") {
            this.setState({ incomingCall: payload as IncomingCall });
          }
        },
      });

      const status = await this.client.getStatus();
      this.setState({ status, booting: false });

      if (isSessionLoggedIn(status)) {
        await this.refreshAllData();
      }
      void this.refreshRelayAndSchedules();
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      this.setState({ booting: false, bootError: msg });
    }
  }

  async switchConnectionMode(mode: "embedded" | "remote", remoteUrl: string, remoteToken: string): Promise<void> {
    await this.updateSettings((s) => ({
      ...s,
      connection: { ...s.connection, mode, remoteUrl, remoteToken },
    }));
    this.unsubEvents?.();
    await this.client.getTransport().stop().catch(() => {});

    const nextTransport: Transport =
      mode === "remote"
        ? new HttpTransport(remoteUrl, remoteToken)
        : isTauriEnvironment()
          ? new TauriTransport()
          : new DemoTransport(false);

    this.client.setTransport(nextTransport);
    this.setState({ transportKind: nextTransport.kind });
    await this.bootstrap();
  }

  async refreshRelayAndSchedules(): Promise<void> {
    const [relayStatus, scheduledMessages, reminders] = await Promise.all([
      this.client.relayGetStatus().catch(() => null),
      this.client.scheduledList().catch(() => []),
      this.client.remindersList().catch(() => []),
    ]);
    this.setState({ relayStatus, scheduledMessages, reminders });
  }

  async refreshAllData(): Promise<void> {
    const [threads, labelsPayload, friends, friendRequests] = await Promise.all([
      this.client.listThreads().catch(() => this.state.threads),
      this.client.getLabels().catch(() => ({ labels: this.state.labels })),
      this.client.listFriends().catch(() => this.state.friends),
      this.client.listFriendRequests().catch(() => this.state.friendRequests),
    ]);
    this.setState({
      threads,
      labels: labelsPayload.labels ?? [],
      friends,
      friendRequests,
    });
  }

  async openThread(ref: ThreadRef | null, jumpToMessageId?: string): Promise<void> {
    this.setState({
      activeThread: ref,
      jumpToMessageId: jumpToMessageId ?? null,
    });
    void this.client.setPresence(ref?.kind ?? null, ref?.id ?? null).catch(() => {});
    if (!ref) return;
    const key = threadKey(ref);
    try {
      const [msgRes, details] = await Promise.all([
        this.client.getMessages(ref.kind, ref.id),
        this.client.getThreadInfo(ref.kind, ref.id).catch(() => null),
      ]);
      this.setState((prev) => ({
        messagesByThread: { ...prev.messagesByThread, [key]: msgRes.messages },
        threadDetailsByKey: details
          ? { ...prev.threadDetailsByKey, [key]: details }
          : prev.threadDetailsByKey,
        threads: prev.threads.map((t) =>
          t.kind === ref.kind && t.id === ref.id ? { ...t, unread: 0 } : t,
        ),
      }));
      void this.client.markRead(ref.kind, ref.id).catch(() => {});
      // Hydrate any polls referenced in the conversation
      for (const m of msgRes.messages) {
        if (m.attachment?.poll?.pollId && !this.state.pollsById[m.attachment.poll.pollId]) {
          void this.loadPoll(m.attachment.poll.pollId);
        }
      }
    } catch (err) {
      this.showSnackbar(err instanceof Error ? err.message : "Could not load conversation");
    }
  }

  async loadPoll(pollId: number): Promise<PollDetail | null> {
    try {
      const poll = await this.client.getPoll(pollId);
      this.setState((prev) => ({
        pollsById: { ...prev.pollsById, [pollId]: poll },
      }));
      return poll;
    } catch {
      return null;
    }
  }

  async updateSettings(updater: (prev: AppSettings) => AppSettings): Promise<void> {
    const next = updater(this.state.settings);
    this.setState({ settings: next });
    await this.client.saveSettings(next).catch(() => {});
  }

  async saveMessageBookmark(msg: ChatMessage, threadName: string): Promise<void> {
    const item: SavedMessage = {
      id: `${msg.threadKind}:${msg.threadId}:${msg.id}`,
      threadKind: msg.threadKind,
      threadId: msg.threadId,
      threadName,
      fromName: msg.isSelf ? "You" : msg.fromName || threadName,
      text: msg.text || msg.attachment?.title || "[Attachment]",
      ts: msg.ts,
      savedAt: Date.now(),
    };
    await this.updateSettings((s) => ({
      ...s,
      savedMessages: [item, ...s.savedMessages.filter((x) => x.id !== item.id)],
    }));
    this.showSnackbar("Saved to Saved Messages");
  }

  async removeSavedMessage(id: string): Promise<void> {
    await this.updateSettings((s) => ({
      ...s,
      savedMessages: s.savedMessages.filter((x) => x.id !== id),
    }));
  }

  handleServerEvent(ev: ServerEvent): void {
    this.setState((prev) => ({ ...prev, eventCount: prev.eventCount + 1 }));

    switch (ev.type) {
      case "status": {
        const wasLoggedIn = isSessionLoggedIn(this.state.status);
        this.setState({ status: ev.status });
        if (!wasLoggedIn && isSessionLoggedIn(ev.status)) {
          void this.refreshAllData();
        }
        break;
      }
      case "message": {
        this.ingestMessage(ev.message);
        break;
      }
      case "messages": {
        for (const item of ev.messages) this.ingestMessage(item.message);
        break;
      }
      case "message_updated": {
        this.updateExistingMessage(ev.message);
        break;
      }
      case "messages_updated": {
        for (const m of ev.messages) this.updateExistingMessage(m);
        break;
      }
      case "message_deleted": {
        const key = `${ev.threadKind}:${ev.threadId}`;
        this.setState((prev) => ({
          messagesByThread: {
            ...prev.messagesByThread,
            [key]: (prev.messagesByThread[key] ?? []).filter((m) => m.id !== ev.id),
          },
        }));
        break;
      }
      case "read": {
        this.setState((prev) => ({
          threads: prev.threads.map((t) =>
            t.kind === ev.threadKind && t.id === ev.threadId ? { ...t, unread: 0 } : t,
          ),
        }));
        break;
      }
      case "typing": {
        const key = `${ev.threadKind}:${ev.threadId}`;
        const until = Date.now() + 4500;
        this.setState((prev) => ({
          typingByThread: {
            ...prev.typingByThread,
            [key]: { uid: ev.uid, name: ev.name, until },
          },
        }));
        setTimeout(() => {
          const cur = this.state.typingByThread[key];
          if (cur && cur.until <= Date.now()) {
            this.setState((prev) => {
              const next = { ...prev.typingByThread };
              delete next[key];
              return { typingByThread: next };
            });
          }
        }, 4600);
        break;
      }
      case "threads_changed": {
        void this.refreshAllData();
        break;
      }
      case "labels_changed": {
        void this.client.getLabels().then((res) => this.setState({ labels: res.labels ?? [] })).catch(() => {});
        break;
      }
      case "upload_progress": {
        const key = `${ev.threadKind}:${ev.threadId}`;
        this.setState((prev) => {
          const next = { ...prev.uploadsByThread };
          if (ev.done) delete next[key];
          else next[key] = { uploadId: ev.uploadId, sent: ev.sent, total: ev.total };
          return { uploadsByThread: next };
        });
        break;
      }
      case "poll_changed": {
        void this.loadPoll(ev.pollId);
        break;
      }
      case "call_incoming": {
        this.setState({ incomingCall: ev.call });
        break;
      }
      case "call_ringing": {
        this.setState((prev) =>
          prev.currentCall
            ? { currentCall: { ...prev.currentCall, state: "ringing" } }
            : prev,
        );
        break;
      }
      case "call_connected": {
        this.setState({
          incomingCall: null,
          currentCall: {
            callId: ev.callId,
            callerId: ev.callerId,
            callerName: ev.callerName,
            video: ev.video,
            state: "connected",
            connectedAt: ev.connectedAt,
            outgoing: this.state.currentCall?.outgoing ?? false,
          },
        });
        break;
      }
      case "call_peer": {
        this.setState((prev) =>
          prev.currentCall
            ? {
                currentCall: {
                  ...prev.currentCall,
                  peerCameraOn: ev.cameraOn,
                  peerMuted: ev.muted,
                },
              }
            : prev,
        );
        break;
      }
      case "call_ended": {
        this.setState({ incomingCall: null, currentCall: null, callRecordingActive: false });
        if (ev.act && ev.act !== "ended") {
          this.showSnackbar(`Call ${ev.act.replace(/_/g, " ")}`);
        }
        break;
      }
    }
  }

  private ingestMessage(msg: ChatMessage): void {
    const key = `${msg.threadKind}:${msg.threadId}`;
    const isActive =
      this.state.activeThread?.kind === msg.threadKind &&
      this.state.activeThread?.id === msg.threadId;

    this.setState((prev) => {
      const existing = prev.messagesByThread[key] ?? [];
      const idx = existing.findIndex((m) => m.id === msg.id);
      const nextMsgs =
        idx >= 0
          ? existing.map((m, i) => (i === idx ? msg : m))
          : [...existing, msg].sort((a, b) => a.ts - b.ts);

      const hasThread = prev.threads.some(
        (t) => t.kind === msg.threadKind && t.id === msg.threadId,
      );
      const nextThreads = hasThread
        ? prev.threads.map((t) =>
            t.kind === msg.threadKind && t.id === msg.threadId
              ? {
                  ...t,
                  lastMessage: msg,
                  unread: !isActive && !msg.isSelf ? t.unread + 1 : t.unread,
                }
              : t,
          )
        : [
            {
              id: msg.threadId,
              kind: msg.threadKind,
              name: msg.fromName || msg.threadId,
              lastMessage: msg,
              unread: !isActive && !msg.isSelf ? 1 : 0,
            },
            ...prev.threads,
          ];

      return {
        messagesByThread: { ...prev.messagesByThread, [key]: nextMsgs },
        threads: nextThreads,
      };
    });

    if (msg.attachment?.poll?.pollId) {
      void this.loadPoll(msg.attachment.poll.pollId);
    }
  }

  private updateExistingMessage(msg: ChatMessage): void {
    const key = `${msg.threadKind}:${msg.threadId}`;
    this.setState((prev) => {
      const existing = prev.messagesByThread[key];
      if (!existing) return prev;
      return {
        messagesByThread: {
          ...prev.messagesByThread,
          [key]: existing.map((m) => (m.id === msg.id ? msg : m)),
        },
        threads: prev.threads.map((t) =>
          t.lastMessage?.id === msg.id ? { ...t, lastMessage: msg } : t,
        ),
      };
    });
  }

  // ---- Call Actions ----

  async startCall(userId: string, video: boolean): Promise<void> {
    try {
      const call = await this.client.startCall(userId, video);
      this.setState({ currentCall: call });
    } catch (err) {
      this.showSnackbar(err instanceof Error ? err.message : "Could not start call");
    }
  }

  async answerIncomingCall(): Promise<void> {
    const inc = this.state.incomingCall;
    if (!inc) return;
    try {
      await this.client.answerCall(inc.callId);
      this.setState({
        incomingCall: null,
        currentCall: {
          callId: inc.callId,
          callerId: inc.callerId,
          callerName: inc.callerName || inc.callerId,
          video: Boolean(inc.video),
          state: "connecting",
          connectedAt: 0,
          outgoing: false,
        },
      });
    } catch (err) {
      this.showSnackbar(err instanceof Error ? err.message : "Could not answer call");
    }
  }

  async declineIncomingCall(): Promise<void> {
    const inc = this.state.incomingCall;
    if (!inc) return;
    await this.client.declineCall(inc.callId).catch(() => {});
    this.setState({ incomingCall: null });
  }

  async hangupCall(): Promise<void> {
    await this.client.hangupCall().catch(() => {});
    if (this.state.callRecordingActive) {
      await this.client.getTransport().callRecordingStop().catch(() => {});
    }
    this.setState({ currentCall: null, incomingCall: null, callRecordingActive: false });
  }

  async toggleCallRecording(): Promise<void> {
    const call = this.state.currentCall;
    if (!call) return;
    if (this.state.callRecordingActive) {
      const path = await this.client.getTransport().callRecordingStop().catch(() => "");
      this.setState({ callRecordingActive: false });
      this.showSnackbar(path ? `Recording saved: ${path}` : "Call recording stopped");
    } else {
      await this.client
        .getTransport()
        .callRecordingStart(call.callId, call.callerName)
        .catch(() => {});
      this.setState({ callRecordingActive: true });
      this.showSnackbar("Recording call audio…");
    }
  }
}

export const appStore = new AppStore();

export function useStore(store: AppStore = appStore): StoreState {
  const [state, setState] = useState<StoreState>(() => store.getState());
  useEffect(() => {
    setState(store.getState());
    return store.subscribe(() => setState(store.getState()));
  }, [store]);
  return state;
}
