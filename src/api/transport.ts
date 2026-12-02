/**
 * Transport abstractions for Zalỏ for Windows:
 *  - `TauriTransport`: Embedded Rust core via Tauri 2 IPC commands & events
 *  - `HttpTransport`: Remote `zalom3ui-server` over HTTP fetch + WebSocket
 *  - `DemoTransport`: Browser-only interactive demo when running outside Tauri
 */

import {
  defaultAppSettings,
  type AppSettings,
  type ChatLabel,
  type ChatMessage,
  type ChatReminder,
  type FriendRequest,
  type Person,
  type PollDetail,
  type RelayStatus,
  type ScheduledMessage,
  type ServerEvent,
  type SessionStatus,
  type StickerInfo,
  type ThreadKind,
  type ThreadSummary,
} from "../state/models";
import { extractOtpCode, foldForSearch } from "../utils/format";

export interface RawRequest {
  method: string;
  pathAndQuery: string;
  contentType?: string;
  bodyBytes?: Uint8Array;
  filePath?: string;
}

export interface RawResponse {
  status: number;
  contentType: string;
  bodyBytes: Uint8Array;
}

export interface HostEventCallbacks {
  onServerEvent: (ev: ServerEvent) => void;
  onRelayStatus?: (status: RelayStatus) => void;
  onOpenThread?: (ref: { kind: ThreadKind; id: string }) => void;
  onCallIncomingWake?: (payload: unknown) => void;
}

export interface Transport {
  readonly kind: "tauri" | "http" | "demo";
  start(): Promise<void>;
  stop(): Promise<void>;
  restart(): Promise<void>;
  request(req: RawRequest): Promise<RawResponse>;
  saveTempBytes(filename: string, bytes: Uint8Array): Promise<string>;
  getStartupLog(): Promise<string>;
  getSystemAccent(): Promise<string | null>;
  loadSettings(): Promise<AppSettings>;
  saveSettings(settings: AppSettings): Promise<void>;
  setPresence(kind: ThreadKind | null, id: string | null): Promise<void>;
  relayGetStatus(): Promise<RelayStatus>;
  relayConfigure(cfg: {
    enabled: boolean;
    host: string;
    port: number;
    customUrl?: string;
    regenerateToken?: boolean;
  }): Promise<RelayStatus>;
  relayGetQr(url: string): Promise<{ pairingUri: string; qrSvg: string }>;
  callAudioOpen(onFrame: (frame: Uint8Array) => void): Promise<void>;
  callAudioSend(frame: Uint8Array): Promise<void>;
  callAudioClose(): Promise<void>;
  callRecordingStart(callId: string, peerName: string): Promise<void>;
  callRecordingStop(): Promise<string | void>;
  scheduledList(): Promise<ScheduledMessage[]>;
  scheduledAdd(item: ScheduledMessage): Promise<void>;
  scheduledRemove(id: string): Promise<void>;
  remindersList(): Promise<ChatReminder[]>;
  remindersAdd(item: ChatReminder): Promise<void>;
  remindersRemove(id: string): Promise<void>;
  backupExport(password: string, destPath: string): Promise<void>;
  backupRestore(password: string, srcPath: string): Promise<void>;
  chatExport(params: {
    kind: ThreadKind;
    id: string;
    threadName: string;
    format: "txt" | "html" | "json";
    destPath: string;
  }): Promise<void>;
  subscribe(callbacks: HostEventCallbacks): Promise<() => void>;
}

// ---- Base64 helpers (browser + Node/jsdom safe) ----

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export function base64ToBytes(b64: string): Uint8Array {
  if (!b64) return new Uint8Array(0);
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

export function encodeUtf8(text: string): Uint8Array {
  return new TextEncoder().encode(text);
}

export function decodeUtf8(bytes: Uint8Array): string {
  return new TextDecoder().decode(bytes);
}

export function isTauriEnvironment(): boolean {
  return (
    typeof window !== "undefined" &&
    Boolean((window as unknown as Record<string, unknown>).__TAURI_INTERNALS__)
  );
}

// ---- Normalizing incoming ServerEvent JSON from Rust/WebSocket ----

export function parseServerEvent(raw: unknown): ServerEvent | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const type = String(obj.type ?? obj.event ?? "");

  switch (type) {
    case "status":
      return { type: "status", status: (obj.status ?? obj.data ?? obj) as SessionStatus };
    case "message":
      return {
        type: "message",
        message: (obj.message ?? obj.data) as ChatMessage,
        notify: Boolean(obj.notify),
        threadName: typeof obj.threadName === "string" ? obj.threadName : "",
        muted: Boolean(obj.muted),
      };
    case "messages":
      return {
        type: "messages",
        messages: Array.isArray(obj.messages)
          ? (obj.messages as Array<{
              message: ChatMessage;
              notify?: boolean;
              threadName?: string;
              muted?: boolean;
            }>)
          : [],
      };
    case "read": {
      const thread = (obj.thread as Record<string, string> | undefined) ?? {};
      return {
        type: "read",
        threadKind: ((obj.threadKind ?? thread.kind ?? "user") as ThreadKind),
        threadId: String(obj.threadId ?? thread.id ?? ""),
      };
    }
    case "call":
    case "call_incoming": {
      const sub = String(obj.act ?? obj.subType ?? "");
      if (type === "call" && sub && sub !== "incoming") {
        if (sub === "ended" || sub === "declined" || sub === "cancelled") {
          return { type: "call_ended", callId: String(obj.callId ?? ""), act: sub };
        }
        if (sub === "ringing") {
          return { type: "call_ringing", callId: String(obj.callId ?? "") };
        }
      }
      return {
        type: "call_incoming",
        call: (obj.call ?? obj) as ServerEvent & { type: "call_incoming" } extends { call: infer C } ? C : never,
      };
    }
    case "call_ended":
      return {
        type: "call_ended",
        callId: String(obj.callId ?? ""),
        act: typeof obj.act === "string" ? obj.act : "",
      };
    case "call_ringing":
      return { type: "call_ringing", callId: String(obj.callId ?? "") };
    case "call_connected":
      return {
        type: "call_connected",
        callId: String(obj.callId ?? ""),
        callerId: String(obj.callerId ?? ""),
        callerName: String(obj.callerName ?? ""),
        video: Boolean(obj.video),
        connectedAt: Number(obj.connectedAt ?? Date.now()),
      };
    case "call_peer":
      return {
        type: "call_peer",
        callId: String(obj.callId ?? ""),
        cameraOn: Boolean(obj.cameraOn),
        muted: Boolean(obj.muted),
      };
    case "message_updated":
      return { type: "message_updated", message: (obj.message ?? obj.data) as ChatMessage };
    case "messages_updated":
      return {
        type: "messages_updated",
        messages: Array.isArray(obj.messages) ? (obj.messages as ChatMessage[]) : [],
      };
    case "message_deleted": {
      const thread = (obj.thread as Record<string, string> | undefined) ?? {};
      return {
        type: "message_deleted",
        threadKind: (obj.threadKind ?? thread.kind ?? "user") as ThreadKind,
        threadId: String(obj.threadId ?? thread.id ?? ""),
        id: String(obj.id ?? obj.msgId ?? ""),
      };
    }
    case "typing": {
      const thread = (obj.thread as Record<string, string> | undefined) ?? {};
      return {
        type: "typing",
        threadKind: (obj.threadKind ?? thread.kind ?? "user") as ThreadKind,
        threadId: String(obj.threadId ?? thread.id ?? ""),
        uid: String(obj.uid ?? ""),
        name: String(obj.name ?? ""),
      };
    }
    case "threads_changed":
      return { type: "threads_changed" };
    case "labels_changed":
      return { type: "labels_changed" };
    case "upload_progress": {
      const thread = (obj.thread as Record<string, string> | undefined) ?? {};
      return {
        type: "upload_progress",
        threadKind: (obj.threadKind ?? thread.kind ?? "user") as ThreadKind,
        threadId: String(obj.threadId ?? thread.id ?? ""),
        uploadId: String(obj.uploadId ?? ""),
        sent: Number(obj.sent ?? 0),
        total: Number(obj.total ?? 0),
        done: Boolean(obj.done),
      };
    }
    case "poll_changed":
      return { type: "poll_changed", pollId: Number(obj.pollId ?? 0) };
    default:
      return null;
  }
}

// ---- LocalStorage fallback helper for settings in non-Tauri modes ----

const LS_SETTINGS_KEY = "zalom3ui_win_settings_v1";
const LS_SCHEDULED_KEY = "zalom3ui_win_scheduled_v1";
const LS_REMINDERS_KEY = "zalom3ui_win_reminders_v1";

function loadLocalJson<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) return fallback;
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

function saveLocalJson<T>(key: string, value: T): void {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // ignore quota errors
  }
}

function mergeSettings(raw: Partial<AppSettings> | null | undefined): AppSettings {
  const def = defaultAppSettings();
  if (!raw) return def;
  return {
    appearance: { ...def.appearance, ...(raw.appearance ?? {}) },
    extras: {
      ...def.extras,
      ...(raw.extras ?? {}),
      screenPrivacy: {
        ...def.extras.screenPrivacy,
        ...(raw.extras?.screenPrivacy ?? {}),
      },
    },
    connection: { ...def.connection, ...(raw.connection ?? {}) },
    security: { ...def.security, ...(raw.security ?? {}) },
    developer: { ...def.developer, ...(raw.developer ?? {}) },
    savedMessages: Array.isArray(raw.savedMessages) ? raw.savedMessages : def.savedMessages,
  };
}

// ---- 1. TauriTransport ----

export class TauriTransport implements Transport {
  readonly kind = "tauri" as const;

  private async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<T>(cmd, args);
  }

  async start(): Promise<void> {
    await this.invoke("core_start");
  }

  async stop(): Promise<void> {
    await this.invoke("core_stop");
  }

  async restart(): Promise<void> {
    await this.invoke("core_restart");
  }

  async request(req: RawRequest): Promise<RawResponse> {
    if (req.filePath) {
      const resp = await this.invoke<{
        status: number;
        contentType: string;
        bodyBase64: string;
      }>("core_request_file", {
        method: req.method,
        pathAndQuery: req.pathAndQuery,
        contentType: req.contentType ?? "application/octet-stream",
        filePath: req.filePath,
      });
      return {
        status: resp.status,
        contentType: resp.contentType,
        bodyBytes: base64ToBytes(resp.bodyBase64),
      };
    }

    const resp = await this.invoke<{
      status: number;
      contentType: string;
      bodyBase64: string;
    }>("core_request", {
      method: req.method,
      pathAndQuery: req.pathAndQuery,
      contentType: req.contentType ?? null,
      bodyBase64: req.bodyBytes ? bytesToBase64(req.bodyBytes) : "",
    });
    return {
      status: resp.status,
      contentType: resp.contentType,
      bodyBytes: base64ToBytes(resp.bodyBase64),
    };
  }

  async saveTempBytes(filename: string, bytes: Uint8Array): Promise<string> {
    return this.invoke<string>("core_save_temp_bytes", {
      filename,
      bytesBase64: bytesToBase64(bytes),
    });
  }

  async getStartupLog(): Promise<string> {
    return this.invoke<string>("core_get_startup_log");
  }

  async getSystemAccent(): Promise<string | null> {
    try {
      return await this.invoke<string | null>("core_get_system_accent");
    } catch {
      return null;
    }
  }

  async loadSettings(): Promise<AppSettings> {
    try {
      const raw = await this.invoke<Partial<AppSettings>>("settings_load");
      return mergeSettings(raw);
    } catch {
      return mergeSettings(loadLocalJson<Partial<AppSettings>>(LS_SETTINGS_KEY, {}));
    }
  }

  async saveSettings(settings: AppSettings): Promise<void> {
    saveLocalJson(LS_SETTINGS_KEY, settings);
    await this.invoke("settings_save", { settings });
  }

  async setPresence(kind: ThreadKind | null, id: string | null): Promise<void> {
    await this.invoke("app_set_presence", { kind, id });
  }

  async relayGetStatus(): Promise<RelayStatus> {
    return this.invoke<RelayStatus>("relay_get_status");
  }

  async relayConfigure(cfg: {
    enabled: boolean;
    host: string;
    port: number;
    customUrl?: string;
    regenerateToken?: boolean;
  }): Promise<RelayStatus> {
    return this.invoke<RelayStatus>("relay_configure", {
      enabled: cfg.enabled,
      host: cfg.host,
      port: cfg.port,
      customUrl: cfg.customUrl ?? null,
      regenerateToken: Boolean(cfg.regenerateToken),
    });
  }

  async relayGetQr(url: string): Promise<{ pairingUri: string; qrSvg: string }> {
    return this.invoke<{ pairingUri: string; qrSvg: string }>("relay_get_qr", { url });
  }

  async callAudioOpen(onFrame: (frame: Uint8Array) => void): Promise<void> {
    const { Channel } = await import("@tauri-apps/api/core");
    const channel = new Channel<number[]>();
    channel.onmessage = (arr) => {
      onFrame(new Uint8Array(arr));
    };
    await this.invoke("call_audio_open", { onFrame: channel });
  }

  async callAudioSend(frame: Uint8Array): Promise<void> {
    await this.invoke("call_audio_send", { frame: Array.from(frame) });
  }

  async callAudioClose(): Promise<void> {
    await this.invoke("call_audio_close");
  }

  async callRecordingStart(callId: string, peerName: string): Promise<void> {
    await this.invoke("call_recording_start", { callId, peerName });
  }

  async callRecordingStop(): Promise<string | void> {
    return this.invoke<string | void>("call_recording_stop");
  }

  async scheduledList(): Promise<ScheduledMessage[]> {
    return this.invoke<ScheduledMessage[]>("scheduled_list");
  }

  async scheduledAdd(item: ScheduledMessage): Promise<void> {
    await this.invoke("scheduled_add", { item });
  }

  async scheduledRemove(id: string): Promise<void> {
    await this.invoke("scheduled_remove", { id });
  }

  async remindersList(): Promise<ChatReminder[]> {
    return this.invoke<ChatReminder[]>("reminders_list");
  }

  async remindersAdd(item: ChatReminder): Promise<void> {
    await this.invoke("reminders_add", { item });
  }

  async remindersRemove(id: string): Promise<void> {
    await this.invoke("reminders_remove", { id });
  }

  async backupExport(password: string, destPath: string): Promise<void> {
    await this.invoke("backup_export", { password, destPath });
  }

  async backupRestore(password: string, srcPath: string): Promise<void> {
    await this.invoke("backup_restore", { password, srcPath });
  }

  async chatExport(params: {
    kind: ThreadKind;
    id: string;
    threadName: string;
    format: "txt" | "html" | "json";
    destPath: string;
  }): Promise<void> {
    await this.invoke("chat_export", params);
  }

  async subscribe(callbacks: HostEventCallbacks): Promise<() => void> {
    const { listen } = await import("@tauri-apps/api/event");
    const unsubs: Array<() => void> = [];

    unsubs.push(
      await listen<unknown>("zalo-event", (ev) => {
        const parsed = parseServerEvent(ev.payload);
        if (parsed) callbacks.onServerEvent(parsed);
      }),
    );

    if (callbacks.onRelayStatus) {
      unsubs.push(
        await listen<RelayStatus>("relay-status", (ev) => {
          callbacks.onRelayStatus?.(ev.payload);
        }),
      );
    }

    if (callbacks.onOpenThread) {
      unsubs.push(
        await listen<{ kind: ThreadKind; id: string }>("open-thread", (ev) => {
          callbacks.onOpenThread?.(ev.payload);
        }),
      );
    }

    if (callbacks.onCallIncomingWake) {
      unsubs.push(
        await listen<unknown>("call-incoming-wake", (ev) => {
          callbacks.onCallIncomingWake?.(ev.payload);
        }),
      );
    }

    return () => {
      for (const fn of unsubs) fn();
    };
  }
}

// ---- 2. HttpTransport (remote zalom3ui-server) ----

export class HttpTransport implements Transport {
  readonly kind = "http" as const;
  private baseUrl: string;
  private token: string;
  private ws: WebSocket | null = null;
  private closed = false;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;

  constructor(baseUrl: string, token = "") {
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.token = token.trim();
  }

  configure(baseUrl: string, token: string): void {
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.token = token.trim();
  }

  async start(): Promise<void> {
    this.closed = false;
  }

  async stop(): Promise<void> {
    this.closed = true;
    if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
    this.ws?.close();
    this.ws = null;
  }

  async restart(): Promise<void> {
    await this.stop();
    await this.start();
  }

  async request(req: RawRequest): Promise<RawResponse> {
    const headers: Record<string, string> = {};
    if (req.contentType) headers["Content-Type"] = req.contentType;
    if (this.token) headers["Authorization"] = `Bearer ${this.token}`;

    const bodyInit =
      req.bodyBytes && req.method !== "GET" && req.method !== "HEAD"
        ? (req.bodyBytes.buffer.slice(
            req.bodyBytes.byteOffset,
            req.bodyBytes.byteOffset + req.bodyBytes.byteLength,
          ) as ArrayBuffer)
        : undefined;

    const res = await fetch(`${this.baseUrl}${req.pathAndQuery}`, {
      method: req.method,
      headers,
      body: bodyInit,
    });
    const buf = new Uint8Array(await res.arrayBuffer());
    return {
      status: res.status,
      contentType: res.headers.get("content-type") ?? "",
      bodyBytes: buf,
    };
  }

  async saveTempBytes(filename: string): Promise<string> {
    return filename;
  }

  async getStartupLog(): Promise<string> {
    return `Connected to remote server ${this.baseUrl}`;
  }

  async getSystemAccent(): Promise<string | null> {
    return null;
  }

  async loadSettings(): Promise<AppSettings> {
    return mergeSettings(loadLocalJson<Partial<AppSettings>>(LS_SETTINGS_KEY, {}));
  }

  async saveSettings(settings: AppSettings): Promise<void> {
    saveLocalJson(LS_SETTINGS_KEY, settings);
  }

  async setPresence(kind: ThreadKind | null, id: string | null): Promise<void> {
    await this.request({
      method: "PUT",
      pathAndQuery: "/api/presence",
      contentType: "application/json",
      bodyBytes: encodeUtf8(JSON.stringify(kind && id ? { kind, id } : {})),
    });
  }

  async relayGetStatus(): Promise<RelayStatus> {
    return {
      enabled: false,
      running: false,
      host: "0.0.0.0",
      port: 8787,
      token: "",
      urls: [],
      selectedUrl: this.baseUrl,
      pairingUri: "",
      qrSvg: "",
      connectedClients: 0,
      error: "Relay mode is only available when running the embedded desktop core.",
    };
  }

  async relayConfigure(): Promise<RelayStatus> {
    return this.relayGetStatus();
  }

  async relayGetQr(url: string): Promise<{ pairingUri: string; qrSvg: string }> {
    return { pairingUri: url, qrSvg: "" };
  }

  async callAudioOpen(): Promise<void> {}
  async callAudioSend(): Promise<void> {}
  async callAudioClose(): Promise<void> {}
  async callRecordingStart(): Promise<void> {}
  async callRecordingStop(): Promise<void> {}

  async scheduledList(): Promise<ScheduledMessage[]> {
    return loadLocalJson<ScheduledMessage[]>(LS_SCHEDULED_KEY, []);
  }
  async scheduledAdd(item: ScheduledMessage): Promise<void> {
    const list = await this.scheduledList();
    list.push(item);
    saveLocalJson(LS_SCHEDULED_KEY, list);
  }
  async scheduledRemove(id: string): Promise<void> {
    const list = (await this.scheduledList()).filter((x) => x.id !== id);
    saveLocalJson(LS_SCHEDULED_KEY, list);
  }

  async remindersList(): Promise<ChatReminder[]> {
    return loadLocalJson<ChatReminder[]>(LS_REMINDERS_KEY, []);
  }
  async remindersAdd(item: ChatReminder): Promise<void> {
    const list = await this.remindersList();
    list.push(item);
    saveLocalJson(LS_REMINDERS_KEY, list);
  }
  async remindersRemove(id: string): Promise<void> {
    const list = (await this.remindersList()).filter((x) => x.id !== id);
    saveLocalJson(LS_REMINDERS_KEY, list);
  }

  async backupExport(): Promise<void> {
    throw new Error("Encrypted backup export requires the embedded desktop host.");
  }
  async backupRestore(): Promise<void> {
    throw new Error("Encrypted backup restore requires the embedded desktop host.");
  }
  async chatExport(): Promise<void> {
    // Handled in-browser as file download when remote
  }

  async subscribe(callbacks: HostEventCallbacks): Promise<() => void> {
    this.closed = false;
    const connect = () => {
      if (this.closed) return;
      const wsBase = this.baseUrl.replace(/^http/i, "ws");
      const tokenQuery = this.token ? `?token=${encodeURIComponent(this.token)}` : "";
      const ws = new WebSocket(`${wsBase}/ws${tokenQuery}`);
      this.ws = ws;

      ws.onmessage = (ev) => {
        try {
          const parsed = parseServerEvent(JSON.parse(String(ev.data)));
          if (parsed) callbacks.onServerEvent(parsed);
        } catch {
          // ignore malformed frames
        }
      };

      ws.onclose = () => {
        if (!this.closed) {
          this.reconnectTimer = setTimeout(connect, 2500);
        }
      };
    };

    connect();
    return () => {
      this.closed = true;
      if (this.reconnectTimer) clearTimeout(this.reconnectTimer);
      this.ws?.close();
      this.ws = null;
    };
  }
}

// ---- 3. DemoTransport (realistic Vietnamese & English desktop preview) ----

function buildSampleQrSvg(seed: string): string {
  // Deterministic crisp 21x21 pseudo-QR SVG for previewing relay pairing & login QR
  let h = 2166136261;
  for (let i = 0; i < seed.length; i++) {
    h ^= seed.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const size = 21;
  const cells: string[] = [];
  const inFinder = (x: number, y: number) =>
    (x < 7 && y < 7) || (x >= size - 7 && y < 7) || (x < 7 && y >= size - 7);

  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      let dark = false;
      if (inFinder(x, y)) {
        const lx = x >= size - 7 ? x - (size - 7) : x;
        const ly = y >= size - 7 ? y - (size - 7) : y;
        dark =
          lx === 0 ||
          lx === 6 ||
          ly === 0 ||
          ly === 6 ||
          (lx >= 2 && lx <= 4 && ly >= 2 && ly <= 4);
      } else {
        h ^= (x * 73 + y * 137) & 0xff;
        h = Math.imul(h, 16777619);
        dark = (h & 3) === 0 || (h & 5) === 5;
      }
      if (dark) {
        cells.push(`<rect x="${x + 2}" y="${y + 2}" width="1" height="1" fill="#111111"/>`);
      }
    }
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size + 4} ${size + 4}" shape-rendering="crispEdges"><rect width="${size + 4}" height="${size + 4}" fill="#ffffff"/>${cells.join("")}</svg>`;
}

export class DemoTransport implements Transport {
  readonly kind = "demo" as const;
  private listeners = new Set<HostEventCallbacks>();
  private status: SessionStatus;
  private threads: ThreadSummary[];
  private messagesByKey: Record<string, ChatMessage[]>;
  private polls: Record<number, PollDetail>;
  private labels: ChatLabel[];
  private friends: Person[];
  private friendRequests: FriendRequest[];
  private relay: RelayStatus;
  private scheduled: ScheduledMessage[] = [];
  private reminders: ChatReminder[] = [];
  private nextId = 5000;

  constructor(startLoggedOut = false) {
    const now = Date.now();
    const min = 60_000;
    const hr = 60 * min;

    this.status = startLoggedOut
      ? { state: "logged_out" }
      : {
          state: "ready",
          ownId: "me-001",
          ownName: "Minh Quân",
          ownAvatar: "",
        };

    const poll1: PollDetail = {
      pollId: 901,
      question: "Trưa nay team mình ăn gì? 🍜",
      creatorId: "u-duc",
      creatorName: "Nguyễn Đức",
      closed: false,
      expired: false,
      expiresAt: now + 4 * hr,
      createdAt: now - 45 * min,
      allowMultiple: true,
      allowAddOptions: true,
      anonymous: false,
      resultsHidden: false,
      totalVotes: 6,
      voterCount: 4,
      myVotes: [1],
      canVote: true,
      canAddOptions: true,
      canClose: true,
      options: [
        {
          id: 1,
          text: "Phở bò tái nạm",
          votes: 3,
          voted: true,
          voters: [
            { id: "me-001", name: "Minh Quân" },
            { id: "u-duc", name: "Nguyễn Đức" },
            { id: "u-linh", name: "Thùy Linh" },
          ],
        },
        {
          id: 2,
          text: "Bún chả Hà Nội",
          votes: 2,
          voted: false,
          voters: [
            { id: "u-huy", name: "Gia Huy" },
            { id: "u-linh", name: "Thùy Linh" },
          ],
        },
        {
          id: 3,
          text: "Cơm tấm sườn bì chả",
          votes: 1,
          voted: false,
          voters: [{ id: "u-duc", name: "Nguyễn Đức" }],
        },
      ],
    };

    this.polls = { 901: poll1 };

    const ducMsgs: ChatMessage[] = [
      {
        id: "m-101",
        threadId: "u-duc",
        threadKind: "user",
        fromId: "u-duc",
        fromName: "Nguyễn Đức",
        isSelf: false,
        ts: now - 26 * hr,
        msgType: "webchat",
        text: "Ê Quân ơi, bản Windows M3E build thử chưa?",
      },
      {
        id: "m-102",
        threadId: "u-duc",
        threadKind: "user",
        fromId: "me-001",
        fromName: "Minh Quân",
        isSelf: true,
        ts: now - 25 * hr,
        msgType: "webchat",
        text: "Đang chạy thử đây, mượt cực kỳ luôn! Có cả Relay sang Android nữa.",
        status: "seen",
      },
      {
        id: "m-103",
        threadId: "u-duc",
        threadKind: "user",
        fromId: "u-duc",
        fromName: "Nguyễn Đức",
        isSelf: false,
        ts: now - 14 * min,
        msgType: "webchat",
        text: "Tuyệt vời 👏 gửi anh file spec mới nhất nhé",
      },
      {
        id: "m-104",
        threadId: "u-duc",
        threadKind: "user",
        fromId: "u-duc",
        fromName: "Nguyễn Đức",
        isSelf: false,
        ts: now - 13 * min,
        msgType: "webchat",
        text: "Với nhớ bật ReptDoc Gold xem thử trên màn hình OLED 😎",
        reactions: [
          { key: "heart", emoji: "❤️", count: 2, mine: true, people: 2, mineCount: 1 },
          { key: "haha", emoji: "😆", count: 1, mine: false, people: 1, mineCount: 0 },
        ],
      },
      {
        id: "m-105",
        threadId: "u-duc",
        threadKind: "user",
        fromId: "me-001",
        fromName: "Minh Quân",
        isSelf: true,
        ts: now - 10 * min,
        msgType: "share.file",
        text: "",
        attachment: {
          kind: "file",
          title: "ZaloM3E_Desktop_Spec_v2.pdf",
          size: 2_458_624,
          fileExt: "pdf",
          href: "#",
        },
        status: "delivered",
      },
      {
        id: "m-106",
        threadId: "u-duc",
        threadKind: "user",
        fromId: "me-001",
        fromName: "Minh Quân",
        isSelf: true,
        ts: now - 9 * min,
        msgType: "webchat",
        text: "Đây nha anh Đức, check giúp em phần Relay QR!",
        quote: {
          msgId: "m-103",
          fromId: "u-duc",
          fromName: "Nguyễn Đức",
          text: "Tuyệt vời 👏 gửi anh file spec mới nhất nhé",
        },
        status: "seen",
      },
    ];

    const groupMsgs: ChatMessage[] = [
      {
        id: "m-201",
        threadId: "g-design",
        threadKind: "group",
        fromId: "u-linh",
        fromName: "Thùy Linh",
        isSelf: false,
        ts: now - 50 * min,
        msgType: "webchat",
        text: "Mọi người chốt chỗ ăn trưa nhanh kẻo hết bàn nhé!",
      },
      {
        id: "m-202",
        threadId: "g-design",
        threadKind: "group",
        fromId: "u-duc",
        fromName: "Nguyễn Đức",
        isSelf: false,
        ts: now - 45 * min,
        msgType: "group.poll",
        text: "Trưa nay team mình ăn gì? 🍜",
        attachment: {
          kind: "poll",
          poll: { pollId: 901, question: "Trưa nay team mình ăn gì? 🍜" },
        },
      },
      {
        id: "m-203",
        threadId: "g-design",
        threadKind: "group",
        fromId: "u-huy",
        fromName: "Gia Huy",
        isSelf: false,
        ts: now - 20 * min,
        msgType: "chat.voice",
        text: "",
        attachment: {
          kind: "voice",
          duration: 18_000,
          href: "",
        },
      },
      {
        id: "m-204",
        threadId: "g-design",
        threadKind: "group",
        fromId: "me-001",
        fromName: "Minh Quân",
        isSelf: true,
        ts: now - 4 * min,
        msgType: "webchat",
        text: "@Nguyễn Đức em vote Phở bò rồi nhé!",
        mentions: [{ uid: "u-duc", pos: 0, len: 11 }],
        status: "seen",
        seenCount: 3,
      },
    ];

    const bankMsgs: ChatMessage[] = [
      {
        id: "m-301",
        threadId: "oa-vcb",
        threadKind: "user",
        fromId: "oa-vcb",
        fromName: "Vietcombank Digibank",
        isSelf: false,
        ts: now - 2 * min,
        msgType: "chat.ecard",
        text: "Mã xác thực OTP giao dịch của Quý khách là 482910. Không chia sẻ mã này cho bất kỳ ai.",
        otp: "482910",
        attachment: {
          kind: "embed",
          title: "Xác thực giao dịch Digibank",
          description: "Mã OTP có hiệu lực trong 120 giây. Giao dịch thanh toán trực tuyến.",
          domain: "vietcombank.com.vn",
          actionLabel: "CHI TIẾT GIAO DỊCH",
          href: "https://vietcombank.com.vn",
          otp: "482910",
        },
      },
    ];

    const linhMsgs: ChatMessage[] = [
      {
        id: "m-401",
        threadId: "u-linh",
        threadKind: "user",
        fromId: "u-linh",
        fromName: "Thùy Linh",
        isSelf: false,
        ts: now - 3 * hr,
        msgType: "chat.call",
        text: "Missed voice call",
        attachment: {
          kind: "call",
          call: { video: false, missed: true, outgoing: false },
          duration: 0,
        },
      },
      {
        id: "m-402",
        threadId: "u-linh",
        threadKind: "user",
        fromId: "u-linh",
        fromName: "Thùy Linh",
        isSelf: false,
        ts: now - 2 * hr,
        msgType: "webchat",
        text: "Khi nào rảnh gọi lại cho mình nha!",
      },
    ];

    this.messagesByKey = {
      "user:u-duc": ducMsgs,
      "group:g-design": groupMsgs,
      "user:oa-vcb": bankMsgs,
      "user:u-linh": linhMsgs,
    };

    this.threads = [
      {
        id: "u-duc",
        kind: "user",
        name: "Nguyễn Đức",
        avatar: "",
        lastMessage: ducMsgs[ducMsgs.length - 1],
        unread: 0,
        pinned: true,
      },
      {
        id: "g-design",
        kind: "group",
        name: "Zalỏ M3E Team ✨",
        avatar: "",
        lastMessage: groupMsgs[groupMsgs.length - 1],
        unread: 3,
        pinned: true,
      },
      {
        id: "u-linh",
        kind: "user",
        name: "Thùy Linh",
        avatar: "",
        lastMessage: linhMsgs[linhMsgs.length - 1],
        unread: 1,
      },
      {
        id: "oa-vcb",
        kind: "user",
        name: "Vietcombank Digibank",
        avatar: "",
        lastMessage: bankMsgs[bankMsgs.length - 1],
        unread: 1,
        isOfficialAccount: true,
      },
    ];

    this.labels = [
      { id: 1, text: "Work", color: "#2C6BED", conversations: ["user:u-duc", "group:g-design"] },
      { id: 2, text: "Family & Friends", color: "#1E7D54", conversations: ["user:u-linh"] },
      { id: 3, text: "Finance", color: "#E6C275", conversations: ["user:oa-vcb"] },
    ];

    this.friends = [
      { id: "u-duc", name: "Nguyễn Đức" },
      { id: "u-linh", name: "Thùy Linh" },
      { id: "u-huy", name: "Gia Huy" },
      { id: "u-mai", name: "Ngọc Mai" },
    ];

    this.friendRequests = [
      {
        id: "u-khoa",
        name: "Trần Đăng Khoa",
        message: "Chào Quân, mình là Khoa bên team Rust core đây!",
        time: now - 35 * min,
      },
    ];

    const defaultPairing = "zalom3ui://pair?url=http%3A%2F%2F192.168.1.42%3A8787&token=demo-relay-token-8f3a";
    this.relay = {
      enabled: true,
      running: true,
      host: "0.0.0.0",
      port: 8787,
      token: "demo-relay-token-8f3a",
      urls: [
        { label: "LAN (Wi-Fi)", url: "http://192.168.1.42:8787" },
        { label: "Tailscale", url: "http://100.88.14.9:8787" },
        { label: "Localhost", url: "http://127.0.0.1:8787" },
      ],
      selectedUrl: "http://192.168.1.42:8787",
      pairingUri: defaultPairing,
      qrSvg: buildSampleQrSvg(defaultPairing),
      connectedClients: 1,
      error: null,
    };
  }

  private emit(ev: ServerEvent): void {
    for (const cb of this.listeners) cb.onServerEvent(ev);
  }

  async start(): Promise<void> {}
  async stop(): Promise<void> {}
  async restart(): Promise<void> {
    this.emit({ type: "status", status: this.status });
  }

  async saveTempBytes(filename: string): Promise<string> {
    return `/tmp/${filename}`;
  }

  async getStartupLog(): Promise<string> {
    return "[demo] Zalỏ for Windows embedded core initialized (DemoTransport)\n[demo] Loaded 4 conversations and 1 active poll.";
  }

  async getSystemAccent(): Promise<string | null> {
    return "#0078D4";
  }

  async loadSettings(): Promise<AppSettings> {
    return mergeSettings(loadLocalJson<Partial<AppSettings>>(LS_SETTINGS_KEY, {}));
  }

  async saveSettings(settings: AppSettings): Promise<void> {
    saveLocalJson(LS_SETTINGS_KEY, settings);
  }

  async setPresence(): Promise<void> {}

  async relayGetStatus(): Promise<RelayStatus> {
    return { ...this.relay };
  }

  async relayConfigure(cfg: {
    enabled: boolean;
    host: string;
    port: number;
    customUrl?: string;
    regenerateToken?: boolean;
  }): Promise<RelayStatus> {
    const token = cfg.regenerateToken
      ? `relay-${Math.random().toString(36).slice(2, 12)}`
      : this.relay.token;
    const baseUrl = cfg.customUrl?.trim() || `http://192.168.1.42:${cfg.port}`;
    const pairingUri = `zalom3ui://pair?url=${encodeURIComponent(baseUrl)}&token=${encodeURIComponent(token)}`;
    this.relay = {
      ...this.relay,
      enabled: cfg.enabled,
      running: cfg.enabled,
      host: cfg.host,
      port: cfg.port,
      token,
      selectedUrl: baseUrl,
      pairingUri,
      qrSvg: buildSampleQrSvg(pairingUri),
    };
    for (const cb of this.listeners) cb.onRelayStatus?.(this.relay);
    return { ...this.relay };
  }

  async relayGetQr(url: string): Promise<{ pairingUri: string; qrSvg: string }> {
    const pairingUri = `zalom3ui://pair?url=${encodeURIComponent(url)}&token=${encodeURIComponent(this.relay.token)}`;
    this.relay.selectedUrl = url;
    this.relay.pairingUri = pairingUri;
    this.relay.qrSvg = buildSampleQrSvg(pairingUri);
    return { pairingUri, qrSvg: this.relay.qrSvg };
  }

  async callAudioOpen(): Promise<void> {}
  async callAudioSend(): Promise<void> {}
  async callAudioClose(): Promise<void> {}
  async callRecordingStart(): Promise<void> {}
  async callRecordingStop(): Promise<string> {
    return "C:\\Users\\Demo\\Documents\\ZaloRecordings\\call_demo.wav";
  }

  async scheduledList(): Promise<ScheduledMessage[]> {
    return [...this.scheduled];
  }
  async scheduledAdd(item: ScheduledMessage): Promise<void> {
    this.scheduled.push(item);
  }
  async scheduledRemove(id: string): Promise<void> {
    this.scheduled = this.scheduled.filter((x) => x.id !== id);
  }

  async remindersList(): Promise<ChatReminder[]> {
    return [...this.reminders];
  }
  async remindersAdd(item: ChatReminder): Promise<void> {
    this.reminders.push(item);
  }
  async remindersRemove(id: string): Promise<void> {
    this.reminders = this.reminders.filter((x) => x.id !== id);
  }

  async backupExport(): Promise<void> {}
  async backupRestore(): Promise<void> {}
  async chatExport(): Promise<void> {}

  async subscribe(callbacks: HostEventCallbacks): Promise<() => void> {
    this.listeners.add(callbacks);
    return () => {
      this.listeners.delete(callbacks);
    };
  }

  private jsonResp(status: number, data: unknown): RawResponse {
    return {
      status,
      contentType: "application/json",
      bodyBytes: encodeUtf8(JSON.stringify(data)),
    };
  }

  private textResp(status: number, text: string): RawResponse {
    return {
      status,
      contentType: "text/plain; charset=utf-8",
      bodyBytes: encodeUtf8(text),
    };
  }

  async request(req: RawRequest): Promise<RawResponse> {
    const [rawPath, rawQuery = ""] = req.pathAndQuery.split("?");
    const segs = rawPath.replace(/^\/+/, "").split("/").map(decodeURIComponent);
    const query = new URLSearchParams(rawQuery);
    const method = req.method.toUpperCase();
    const parseBody = (): Record<string, unknown> => {
      if (!req.bodyBytes || req.bodyBytes.length === 0) return {};
      try {
        return JSON.parse(decodeUtf8(req.bodyBytes)) as Record<string, unknown>;
      } catch {
        return {};
      }
    };

    if (segs[0] !== "api") return this.jsonResp(404, { error: "Not found" });

    // Session
    if (segs.length === 2 && segs[1] === "status") {
      return this.jsonResp(200, this.status);
    }
    if (segs.length === 2 && segs[1] === "login" && method === "POST") {
      const svg = buildSampleQrSvg(`zalo-login-${Date.now()}`);
      this.status = {
        state: "logging_in",
        qrImage: `data:image/svg+xml;base64,${bytesToBase64(encodeUtf8(svg))}`,
      };
      this.emit({ type: "status", status: this.status });
      return this.jsonResp(202, this.status);
    }
    if (segs.length === 2 && segs[1] === "logout" && method === "POST") {
      this.status = { state: "logged_out" };
      this.emit({ type: "status", status: this.status });
      return this.jsonResp(200, this.status);
    }
    if (segs.length === 2 && segs[1] === "reconnect" && method === "POST") {
      this.status = { ...this.status, state: "ready", ownId: "me-001", ownName: "Minh Quân" };
      this.emit({ type: "status", status: this.status });
      return this.jsonResp(202, this.status);
    }

    // Threads
    if (segs.length === 2 && segs[1] === "threads" && method === "GET") {
      return this.jsonResp(200, this.threads);
    }
    if (segs.length === 5 && segs[1] === "threads" && segs[4] === "messages") {
      const kind = segs[2] as ThreadKind;
      const id = segs[3];
      const key = `${kind}:${id}`;
      const list = this.messagesByKey[key] ?? [];
      if (method === "GET") {
        const thread = this.threads.find((t) => t.kind === kind && t.id === id);
        return this.jsonResp(200, {
          thread: thread ? { id: thread.id, kind: thread.kind, name: thread.name } : null,
          messages: list,
        });
      }
      if (method === "POST") {
        const body = parseBody();
        const text = String(body.text ?? "").trim();
        const msgId = `m-${++this.nextId}`;
        const quoteId = body.quoteId ? String(body.quoteId) : undefined;
        const quoted = quoteId ? list.find((m) => m.id === quoteId) : undefined;
        const newMsg: ChatMessage = {
          id: msgId,
          threadId: id,
          threadKind: kind,
          fromId: "me-001",
          fromName: "Minh Quân",
          isSelf: true,
          ts: Date.now(),
          msgType: "webchat",
          text,
          status: "delivered",
          otp: extractOtpCode(text),
          quote: quoted
            ? { msgId: quoted.id, fromId: quoted.fromId, fromName: quoted.fromName, text: quoted.text }
            : undefined,
          mentions: Array.isArray(body.mentions) ? (body.mentions as ChatMessage["mentions"]) : undefined,
        };
        if (!this.messagesByKey[key]) this.messagesByKey[key] = [];
        this.messagesByKey[key].push(newMsg);
        const th = this.threads.find((t) => t.kind === kind && t.id === id);
        if (th) th.lastMessage = newMsg;
        this.emit({ type: "message", message: newMsg, threadName: th?.name ?? "" });
        return this.jsonResp(201, { msgId });
      }
    }

    if (segs.length === 5 && segs[1] === "threads" && segs[4] === "info") {
      const kind = segs[2] as ThreadKind;
      if (kind === "group") {
        return this.jsonResp(200, {
          members: [
            { id: "me-001", name: "Minh Quân", isAdmin: true },
            { id: "u-duc", name: "Nguyễn Đức", isDeputy: true },
            { id: "u-linh", name: "Thùy Linh" },
            { id: "u-huy", name: "Gia Huy" },
          ],
        });
      }
      return this.jsonResp(200, {
        lastOnline: Date.now() - 2 * 60_000,
        commonGroups: [{ id: "g-design", kind: "group", name: "Zalỏ M3E Team ✨" }],
      });
    }

    if (segs.length === 5 && segs[1] === "threads" && segs[4] === "read") {
      const th = this.threads.find((t) => t.kind === segs[2] && t.id === segs[3]);
      if (th) th.unread = 0;
      this.emit({ type: "read", threadKind: segs[2] as ThreadKind, threadId: segs[3] });
      return this.jsonResp(204, {});
    }

    if (segs.length === 5 && segs[1] === "threads" && segs[4] === "pin" && method === "PUT") {
      const body = parseBody();
      const th = this.threads.find((t) => t.kind === segs[2] && t.id === segs[3]);
      if (th) th.pinned = Boolean(body.pinned);
      this.emit({ type: "threads_changed" });
      return this.jsonResp(204, {});
    }

    if (segs.length === 5 && segs[1] === "threads" && segs[4] === "mute" && method === "PUT") {
      const body = parseBody();
      const th = this.threads.find((t) => t.kind === segs[2] && t.id === segs[3]);
      if (th) {
        th.mutedUntil = body.duration == null ? null : body.duration === "forever" ? -1 : Date.now() + 3_600_000;
      }
      this.emit({ type: "threads_changed" });
      return this.jsonResp(204, {});
    }

    if (segs.length === 7 && segs[1] === "threads" && segs[4] === "messages" && segs[6] === "reaction") {
      const key = `${segs[2]}:${segs[3]}`;
      const msg = (this.messagesByKey[key] ?? []).find((m) => m.id === segs[5]);
      if (msg) {
        const body = parseBody();
        const r = body.reaction ? String(body.reaction) : null;
        const list = [...(msg.reactions ?? [])];
        if (!r) {
          msg.reactions = list.filter((x) => !x.mine);
        } else {
          const emojiMap: Record<string, string> = {
            heart: "❤️",
            like: "👍",
            haha: "😆",
            wow: "😮",
            cry: "😭",
            angry: "😡",
          };
          const emoji = body.custom ? r : emojiMap[r] ?? r;
          const existing = list.find((x) => x.key === r || x.emoji === emoji);
          if (existing) {
            existing.count += 1;
            existing.mine = true;
            existing.mineCount = (existing.mineCount ?? 0) + 1;
          } else {
            list.push({ key: r, emoji, count: 1, mine: true, people: 1, mineCount: 1 });
          }
          msg.reactions = list;
        }
        this.emit({ type: "message_updated", message: { ...msg } });
      }
      return this.jsonResp(204, {});
    }

    if (segs.length === 7 && segs[1] === "threads" && segs[4] === "messages" && segs[6] === "recall") {
      const key = `${segs[2]}:${segs[3]}`;
      const msg = (this.messagesByKey[key] ?? []).find((m) => m.id === segs[5]);
      if (msg) {
        msg.recalledText = msg.text;
        msg.recalled = true;
        msg.text = "Message recalled";
        this.emit({ type: "message_updated", message: { ...msg } });
      }
      return this.jsonResp(204, {});
    }

    if (segs.length === 6 && segs[1] === "threads" && segs[4] === "messages" && method === "DELETE") {
      const key = `${segs[2]}:${segs[3]}`;
      this.messagesByKey[key] = (this.messagesByKey[key] ?? []).filter((m) => m.id !== segs[5]);
      this.emit({
        type: "message_deleted",
        threadKind: segs[2] as ThreadKind,
        threadId: segs[3],
        id: segs[5],
      });
      return this.jsonResp(204, {});
    }

    // Search
    if (segs.length === 2 && segs[1] === "search") {
      const q = foldForSearch(query.get("q") ?? "");
      const results = [];
      for (const th of this.threads) {
        const list = this.messagesByKey[`${th.kind}:${th.id}`] ?? [];
        for (const msg of list) {
          if (!msg.recalled && foldForSearch(msg.text).includes(q)) {
            results.push({
              threadId: th.id,
              threadKind: th.kind,
              threadName: th.name,
              threadAvatar: th.avatar ?? "",
              message: msg,
            });
          }
        }
      }
      return this.jsonResp(200, { results });
    }

    // Labels
    if (segs.length === 2 && segs[1] === "labels") {
      if (method === "GET") return this.jsonResp(200, { labels: this.labels, version: 1 });
      if (method === "PUT") {
        const body = parseBody();
        if (Array.isArray(body.labels)) this.labels = body.labels as ChatLabel[];
        this.emit({ type: "labels_changed" });
        return this.jsonResp(200, { labels: this.labels, version: 2 });
      }
    }

    // Polls
    if (segs[1] === "polls" && segs.length >= 3) {
      const pollId = Number(segs[2]);
      const poll = this.polls[pollId];
      if (!poll) return this.jsonResp(404, { error: "Poll not found" });
      if (segs.length === 3 && method === "GET") return this.jsonResp(200, poll);
      if (segs[3] === "vote" && method === "POST") {
        const body = parseBody();
        const optionIds = Array.isArray(body.optionIds) ? (body.optionIds as number[]) : [];
        poll.myVotes = optionIds;
        poll.options = poll.options.map((opt) => {
          const wasVoted = opt.voted;
          const nowVoted = optionIds.includes(opt.id);
          const delta = (nowVoted ? 1 : 0) - (wasVoted ? 1 : 0);
          return { ...opt, voted: nowVoted, votes: Math.max(0, opt.votes + delta) };
        });
        poll.totalVotes = poll.options.reduce((a, b) => a + b.votes, 0);
        this.emit({ type: "poll_changed", pollId });
        return this.jsonResp(200, poll);
      }
      if (segs[3] === "options" && method === "POST") {
        const body = parseBody();
        const opts = Array.isArray(body.options) ? (body.options as string[]) : [];
        for (const text of opts) {
          poll.options.push({
            id: poll.options.length + 1,
            text,
            votes: 0,
            voted: false,
            voters: [],
          });
        }
        this.emit({ type: "poll_changed", pollId });
        return this.jsonResp(200, poll);
      }
      if (segs[3] === "lock" && method === "POST") {
        poll.closed = true;
        poll.canVote = false;
        this.emit({ type: "poll_changed", pollId });
        return this.jsonResp(200, poll);
      }
    }

    if (segs.length === 4 && segs[1] === "groups" && segs[3] === "polls" && method === "POST") {
      const groupId = segs[2];
      const body = parseBody();
      const pollId = ++this.nextId;
      const opts = (Array.isArray(body.options) ? (body.options as string[]) : []).map((t, i) => ({
        id: i + 1,
        text: t,
        votes: 0,
        voted: false,
        voters: [],
      }));
      const poll: PollDetail = {
        pollId,
        question: String(body.question ?? ""),
        creatorId: "me-001",
        creatorName: "Minh Quân",
        closed: false,
        expired: false,
        allowMultiple: Boolean(body.allowMultiple),
        allowAddOptions: Boolean(body.allowAddOptions),
        anonymous: Boolean(body.anonymous),
        resultsHidden: Boolean(body.hideVotePreview),
        totalVotes: 0,
        voterCount: 0,
        myVotes: [],
        canVote: true,
        canAddOptions: Boolean(body.allowAddOptions),
        canClose: true,
        options: opts,
      };
      this.polls[pollId] = poll;
      const key = `group:${groupId}`;
      const pollMsg: ChatMessage = {
        id: `m-${++this.nextId}`,
        threadId: groupId,
        threadKind: "group",
        fromId: "me-001",
        fromName: "Minh Quân",
        isSelf: true,
        ts: Date.now(),
        msgType: "group.poll",
        text: poll.question,
        attachment: { kind: "poll", poll: { pollId, question: poll.question } },
      };
      if (!this.messagesByKey[key]) this.messagesByKey[key] = [];
      this.messagesByKey[key].push(pollMsg);
      this.emit({ type: "message", message: pollMsg });
      return this.jsonResp(201, poll);
    }

    // Friends & Requests
    if (segs.length === 2 && segs[1] === "friends") return this.jsonResp(200, this.friends);
    if (segs.length === 2 && segs[1] === "friend-requests") return this.jsonResp(200, this.friendRequests);
    if (segs.length === 4 && segs[1] === "friend-requests" && segs[3] === "accept") {
      const reqItem = this.friendRequests.find((f) => f.id === segs[2]);
      if (reqItem) {
        this.friends.push({ id: reqItem.id, name: reqItem.name });
        this.friendRequests = this.friendRequests.filter((f) => f.id !== segs[2]);
      }
      return this.jsonResp(204, {});
    }
    if (segs.length === 4 && segs[1] === "friend-requests" && segs[3] === "reject") {
      this.friendRequests = this.friendRequests.filter((f) => f.id !== segs[2]);
      return this.jsonResp(204, {});
    }

    // Stickers
    if (segs.length === 2 && segs[1] === "stickers") {
      const sample: StickerInfo[] = [
        { id: 101, catId: 1, type: 1, url: "" },
        { id: 102, catId: 1, type: 1, url: "" },
        { id: 103, catId: 2, type: 1, url: "" },
      ];
      return this.jsonResp(200, sample);
    }

    // History sync
    if (segs[1] === "history-sync") {
      if (segs[2] === "status") {
        return this.jsonResp(200, {
          state: "idle",
          progress: 0,
          threadsSynced: 4,
          messagesSynced: 12,
          log: ["[demo] Ready to sync full history from mobile device."],
        });
      }
      if (segs[2] === "start") {
        return this.jsonResp(202, {
          state: "done",
          progress: 1,
          threadsSynced: 4,
          messagesSynced: 12,
          log: ["[demo] Synced 4 conversations (12 messages)."],
        });
      }
      if (segs[2] === "cancel") {
        return this.jsonResp(200, { state: "cancelled", progress: 0 });
      }
    }

    // Calls
    if (segs[1] === "calls") {
      if (segs[2] === "start" && method === "POST") {
        const body = parseBody();
        const userId = String(body.userId ?? "");
        const video = Boolean(body.video);
        const peer = this.threads.find((t) => t.id === userId);
        const call = {
          callId: `call-${++this.nextId}`,
          callerId: userId,
          callerName: peer?.name ?? "Contact",
          video,
          state: "calling",
          connectedAt: 0,
          outgoing: true,
        };
        setTimeout(() => {
          this.emit({
            type: "call_connected",
            callId: call.callId,
            callerId: call.callerId,
            callerName: call.callerName,
            video,
            connectedAt: Date.now(),
          });
        }, 1200);
        return this.jsonResp(200, call);
      }
      if (segs[2] === "hangup" && method === "POST") {
        this.emit({ type: "call_ended", callId: "", act: "ended" });
        return this.jsonResp(204, {});
      }
      return this.jsonResp(204, {});
    }

    // Debug logs
    if (segs[1] === "debug") {
      if (segs[2] === "replay-log") return this.textResp(200, "[demo] Replay log: 0 gaps detected.");
      if (segs[2] === "socket-log") return this.textResp(200, "[demo] Socket log: heartbeat healthy.");
      if (segs[2] === "call-log") return this.textResp(200, "[demo] Call log: no active call errors.");
      if (segs[2] === "replay-mode") return this.jsonResp(200, { mode: "newest" });
    }

    // Group links & board
    if (segs[1] === "groups" && segs[3] === "link") {
      return this.jsonResp(200, { enabled: true, link: "https://zalo.me/g/demo-m3e-team" });
    }
    if (segs[1] === "groups" && segs[3] === "board") {
      return this.jsonResp(200, {
        items: [
          {
            id: "note-1",
            kind: "note",
            title: "Sprint M3E Windows release checklist — test Relay QR + Calls",
            creatorId: "u-duc",
            createTime: Date.now() - 7_200_000,
            pinned: true,
          },
        ],
      });
    }

    // Core prefs
    if (segs.length === 2 && segs[1] === "prefs") {
      return this.jsonResp(200, { keepRecalled: false, readReceipts: true, sendTyping: true });
    }

    return this.jsonResp(204, {});
  }
}
