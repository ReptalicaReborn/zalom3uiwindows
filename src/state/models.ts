/**
 * Core TypeScript data models mirroring Zalỏ Android's `Models.kt`, Rust `zalo-server`
 * DTOs, and Windows Tauri host commands.
 */

export type ThemeMode = "system" | "light" | "dark";

export type ChatAccent =
  | "ultramarine"
  | "gold"
  | "crimson"
  | "forest"
  | "plum"
  | "teal"
  | "slate";

export type ConnectionMode = "embedded" | "remote";

export type FontSizeScale = "small" | "normal" | "large";

export interface SessionStatus {
  state: "logged_out" | "logging_in" | "ready" | "disconnected" | "paused" | string;
  qrImage?: string | null;
  scannedBy?: string | null;
  ownId?: string | null;
  ownName?: string | null;
  ownAvatar?: string | null;
  error?: string | null;
  retrying?: boolean;
  resuming?: boolean;
  loggedOutReason?: "elsewhere" | "expired" | string | null;
}

export function isSessionLoggedIn(s: SessionStatus): boolean {
  return s.state === "ready" || s.state === "disconnected" || s.state === "paused";
}

export function isConnectingWithSavedSession(s: SessionStatus): boolean {
  return s.state === "logging_in" && Boolean(s.resuming) && !s.qrImage;
}

export interface CallInfo {
  video?: boolean;
  missed?: boolean;
  outgoing?: boolean;
}

export interface PollRef {
  pollId: number;
  question?: string;
  event?: string | null;
}

export interface PollVoter {
  id: string;
  name?: string;
}

export interface PollOption {
  id: number;
  text: string;
  votes: number;
  voted: boolean;
  voters?: PollVoter[];
}

export interface PollDetail {
  pollId: number;
  question: string;
  creatorId?: string;
  creatorName?: string;
  closed: boolean;
  expired: boolean;
  expiresAt?: number;
  createdAt?: number;
  allowMultiple: boolean;
  allowAddOptions: boolean;
  anonymous: boolean;
  resultsHidden: boolean;
  totalVotes: number;
  voterCount: number;
  myVotes: number[];
  canVote: boolean;
  canAddOptions: boolean;
  canClose: boolean;
  options: PollOption[];
}

export interface CreatePollRequest {
  question: string;
  options: string[];
  allowMultiple?: boolean;
  allowAddOptions?: boolean;
  anonymous?: boolean;
  hideVotePreview?: boolean;
  expiresAt?: number;
}

export interface StickerRef {
  id: number;
  catId?: number;
  type?: number;
}

export type AttachmentKind =
  | "photo"
  | "sticker"
  | "gif"
  | "video"
  | "voice"
  | "file"
  | "link"
  | "embed"
  | "contact"
  | "location"
  | "call"
  | "poll"
  | "other";

export interface Attachment {
  kind?: AttachmentKind | string | null;
  title?: string | null;
  description?: string | null;
  href?: string | null;
  thumb?: string | null;
  width?: number | null;
  height?: number | null;
  duration?: number | null;
  size?: number | null;
  fileExt?: string | null;
  sticker?: StickerRef | null;
  userId?: string | null;
  call?: CallInfo | null;
  poll?: PollRef | null;
  actionLabel?: string | null;
  otp?: string | null;
  domain?: string | null;
  phone?: string | null;
}

export interface Quote {
  msgId: string;
  fromId?: string;
  fromName?: string;
  text?: string;
}

export interface Mention {
  uid: string;
  pos: number;
  len: number;
}

export interface ReactionSummary {
  key: string;
  emoji: string;
  count: number;
  mine?: boolean;
  people?: number;
  mineCount?: number;
}

export interface ChatMessage {
  id: string;
  cliMsgId?: string;
  threadId: string;
  threadKind: ThreadKind;
  fromId?: string;
  fromName?: string;
  isSelf?: boolean;
  ts: number;
  msgType?: string;
  text: string;
  attachment?: Attachment | null;
  quote?: Quote | null;
  mentions?: Mention[];
  recalled?: boolean;
  recalledText?: string | null;
  recalledAttachment?: Attachment | null;
  reactions?: ReactionSummary[];
  mentionsMe?: boolean;
  status?: "sent" | "delivered" | "seen" | string | null;
  seenCount?: number | null;
  otp?: string | null;
}

export type ThreadKind = "user" | "group";

export interface ThreadRef {
  kind: ThreadKind;
  id: string;
}

export function threadKey(ref: ThreadRef | { kind: string; id: string }): string {
  return `${ref.kind}:${ref.id}`;
}

export interface ThreadSummary {
  id: string;
  kind: ThreadKind;
  name: string;
  avatar?: string;
  lastMessage?: ChatMessage | null;
  unread: number;
  pinned?: boolean;
  mutedUntil?: number | null;
  isOfficialAccount?: boolean;
  isStranger?: boolean;
  archived?: boolean;
}

export interface ThreadMessagesResponse {
  thread?: { id: string; kind: ThreadKind; name: string } | null;
  messages: ChatMessage[];
}

export interface GroupMember {
  id: string;
  name: string;
  avatar?: string;
  isAdmin?: boolean;
  isDeputy?: boolean;
}

export interface Person {
  id: string;
  name: string;
  avatar?: string;
}

export interface FriendRequest {
  id: string;
  name: string;
  avatar?: string;
  message?: string;
  time?: number;
}

export interface FoundUser {
  id: string;
  name: string;
  avatar?: string;
  isFriend?: boolean;
  requested?: boolean;
}

export interface StickerInfo {
  id: number;
  catId?: number;
  type?: number;
  url: string;
}

export interface ThreadInfo {
  id: string;
  kind: ThreadKind;
  name: string;
  avatar?: string;
}

export interface ThreadDetails {
  lastOnline?: number | null;
  members?: GroupMember[] | null;
  commonGroups?: ThreadInfo[];
}

export interface GroupLinkInfo {
  link?: string | null;
  enabled: boolean;
  expirationDate?: number | null;
}

export interface BoardItem {
  id: string;
  kind: string;
  title: string;
  creatorId?: string;
  createTime?: number;
  pinned?: boolean;
}

export interface MessageSearchHit {
  threadId: string;
  threadKind: ThreadKind;
  threadName?: string;
  threadAvatar?: string;
  message: ChatMessage;
}

export interface ChatLabel {
  id: number;
  text: string;
  color?: string;
  conversations: string[];
}

export interface LabelsPayload {
  labels: ChatLabel[];
  version?: number;
}

export interface IncomingCall {
  callId: string;
  callerId: string;
  video?: boolean;
  group?: boolean;
  groupId?: string | null;
  ts?: number;
  callerName?: string;
  groupName?: string | null;
}

export interface CurrentCall {
  callId: string;
  callerId: string;
  callerName: string;
  video: boolean;
  state: "connecting" | "calling" | "ringing" | "connected" | string;
  connectedAt: number;
  outgoing: boolean;
  peerCameraOn?: boolean;
  peerMuted?: boolean;
}

export interface HistorySyncStatus {
  state: "idle" | "running" | "done" | "error" | "cancelled" | string;
  phase?: string;
  progress?: number;
  threadsSynced?: number;
  messagesSynced?: number;
  error?: string | null;
  log?: string[];
}

export interface CorePrefs {
  keepRecalled: boolean;
  readReceipts: boolean;
  sendTyping: boolean;
}

export interface RelayUrlCandidate {
  label: string;
  url: string;
}

export interface RelayStatus {
  enabled: boolean;
  running: boolean;
  host: string;
  port: number;
  token: string;
  urls: RelayUrlCandidate[];
  selectedUrl: string;
  pairingUri: string;
  qrSvg: string;
  connectedClients: number;
  error?: string | null;
}

export interface ScheduledMessage {
  id: string;
  kind: ThreadKind;
  threadId: string;
  threadName: string;
  text: string;
  sendAt: number;
  createdAt: number;
}

export interface ChatReminder {
  id: string;
  kind: ThreadKind;
  threadId: string;
  threadName: string;
  messageId?: string;
  text: string;
  remindAt: number;
  createdAt: number;
}

export interface SavedMessage {
  id: string;
  threadKind: ThreadKind;
  threadId: string;
  threadName: string;
  fromName: string;
  text: string;
  ts: number;
  savedAt: number;
}

export interface QuickReply {
  id: string;
  shortcut: string;
  text: string;
}

export interface Appearance {
  themeMode: ThemeMode;
  accent: ChatAccent;
  dynamicColor: boolean;
  amoledBlack: boolean;
  tintedBackground: boolean;
  reducedMotion: boolean;
  ultraExpressive: boolean;
  fontSize: FontSizeScale;
  compactList: boolean;
}

export interface ScreenPrivacySettings {
  enabled: boolean;
  blurMessages: boolean;
  hideAvatars: boolean;
  hideNames: boolean;
  hidePreviews: boolean;
}

export interface ExtrasSettings {
  // Privacy
  keepRecalled: boolean;
  readReceipts: boolean;
  sendTyping: boolean;
  // Hide on screen
  screenPrivacy: ScreenPrivacySettings;
  // Messages
  doubleClickHeart: boolean;
  confirmRecall: boolean;
  enterToSend: boolean;
  showOtpCopyCard: boolean;
  // Labels
  labelsEnabled: boolean;
  // Quick replies
  quickRepliesEnabled: boolean;
  quickReplies: QuickReply[];
  // Notes & reminders
  notesEnabled: boolean;
  remindersEnabled: boolean;
  // Translation
  translationEnabled: boolean;
  translationTargetLang: string;
  translationEndpoint: string;
  // Alerts (VIP / Keywords)
  vipThreadKeys: string[];
  alertKeywords: string[];
  quietHoursEnabled: boolean;
  quietStart: string;
  quietEnd: string;
  // Notifications
  desktopNotifications: boolean;
  notificationSound: boolean;
  hideNotificationPreview: boolean;
  // Stickers
  recentStickers: StickerInfo[];
  favoriteStickers: StickerInfo[];
  myStickers: StickerInfo[];
  // Scheduled messages
  scheduledEnabled: boolean;
  // Call recording
  callRecordingEnabled: boolean;
  callRecordingAutoRecord: boolean;
  // Export
  defaultExportFormat: "txt" | "html" | "json";
  // Chat wallpaper
  defaultWallpaper: string;
  perChatWallpaper: Record<string, string>;
  // Per-chat customisations
  perChatAccent: Record<string, ChatAccent>;
  perChatNotes: Record<string, string>;
  perChatTtlMs: Record<string, number>;
  // Data
  dataSaver: boolean;
  autoDownloadPhotos: boolean;
  // Desktop Widget / Tray
  ecoTrayMode: boolean;
  minimizeToTray: boolean;
  launchAtStartup: boolean;
  // Custom reactions
  customReactions: string[];
  // Hidden / Official Accounts collapse
  collapseOfficialAccounts: boolean;
}

export interface ConnectionSettings {
  mode: ConnectionMode;
  remoteUrl: string;
  remoteToken: string;
  relayEnabled: boolean;
  relayHost: string;
  relayPort: number;
  relayCustomUrl: string;
}

export interface SecuritySettings {
  appLockEnabled: boolean;
  pinHash: string;
  autoLockMinutes: number;
}

export interface DeveloperSettings {
  perfOverlay: boolean;
  replayMode: "null" | "newest" | "page";
}

export interface AppSettings {
  appearance: Appearance;
  extras: ExtrasSettings;
  connection: ConnectionSettings;
  security: SecuritySettings;
  developer: DeveloperSettings;
  savedMessages: SavedMessage[];
}

export const QUICK_REACTIONS: ReadonlyArray<{ key: string; emoji: string }> = [
  { key: "heart", emoji: "❤️" },
  { key: "like", emoji: "👍" },
  { key: "haha", emoji: "😆" },
  { key: "wow", emoji: "😮" },
  { key: "cry", emoji: "😭" },
  { key: "angry", emoji: "😡" },
];

export interface MuteOptionItem {
  apiValue: "1h" | "4h" | "8am" | "forever";
  label: string;
}

export const MUTE_OPTIONS: ReadonlyArray<MuteOptionItem> = [
  { apiValue: "1h", label: "For 1 hour" },
  { apiValue: "4h", label: "For 4 hours" },
  { apiValue: "8am", label: "Until 8 AM" },
  { apiValue: "forever", label: "Until I turn it back on" },
];

export type ServerEvent =
  | { type: "status"; status: SessionStatus }
  | { type: "message"; message: ChatMessage; notify?: boolean; threadName?: string; muted?: boolean }
  | { type: "messages"; messages: Array<{ message: ChatMessage; notify?: boolean; threadName?: string; muted?: boolean }> }
  | { type: "read"; threadKind: ThreadKind; threadId: string }
  | { type: "call_incoming"; call: IncomingCall }
  | { type: "call_ended"; callId: string; act?: string }
  | { type: "call_ringing"; callId: string }
  | {
      type: "call_connected";
      callId: string;
      callerId: string;
      callerName: string;
      video: boolean;
      connectedAt: number;
    }
  | { type: "call_peer"; callId: string; cameraOn: boolean; muted: boolean }
  | { type: "message_updated"; message: ChatMessage }
  | { type: "messages_updated"; messages: ChatMessage[] }
  | { type: "message_deleted"; threadKind: ThreadKind; threadId: string; id: string }
  | { type: "typing"; threadKind: ThreadKind; threadId: string; uid: string; name: string }
  | { type: "threads_changed" }
  | { type: "labels_changed" }
  | {
      type: "upload_progress";
      threadKind: ThreadKind;
      threadId: string;
      uploadId: string;
      sent: number;
      total: number;
      done: boolean;
    }
  | { type: "poll_changed"; pollId: number };

export function defaultAppSettings(): AppSettings {
  return {
    appearance: {
      themeMode: "system",
      accent: "ultramarine",
      dynamicColor: false,
      amoledBlack: false,
      tintedBackground: false,
      reducedMotion: false,
      ultraExpressive: false,
      fontSize: "normal",
      compactList: false,
    },
    extras: {
      keepRecalled: false,
      readReceipts: true,
      sendTyping: true,
      screenPrivacy: {
        enabled: false,
        blurMessages: true,
        hideAvatars: false,
        hideNames: false,
        hidePreviews: false,
      },
      doubleClickHeart: true,
      confirmRecall: true,
      enterToSend: true,
      showOtpCopyCard: true,
      labelsEnabled: true,
      quickRepliesEnabled: true,
      quickReplies: [
        { id: "qr-1", shortcut: "omw", text: "On my way! Be there in 10 minutes." },
        { id: "qr-2", shortcut: "ok", text: "Got it, thanks!" },
        { id: "qr-3", shortcut: "call", text: "Can't talk right now, I'll call you back shortly." },
      ],
      notesEnabled: true,
      remindersEnabled: true,
      translationEnabled: false,
      translationTargetLang: "en",
      translationEndpoint: "",
      vipThreadKeys: [],
      alertKeywords: [],
      quietHoursEnabled: false,
      quietStart: "23:00",
      quietEnd: "07:00",
      desktopNotifications: true,
      notificationSound: true,
      hideNotificationPreview: false,
      recentStickers: [],
      favoriteStickers: [],
      myStickers: [],
      scheduledEnabled: true,
      callRecordingEnabled: false,
      callRecordingAutoRecord: false,
      defaultExportFormat: "html",
      defaultWallpaper: "none",
      perChatWallpaper: {},
      perChatAccent: {},
      perChatNotes: {},
      perChatTtlMs: {},
      dataSaver: false,
      autoDownloadPhotos: true,
      ecoTrayMode: true,
      minimizeToTray: true,
      launchAtStartup: false,
      customReactions: ["🔥", "🎉", "🙏", "💯", "👀", "🫡"],
      collapseOfficialAccounts: true,
    },
    connection: {
      mode: "embedded",
      remoteUrl: "http://127.0.0.1:8787",
      remoteToken: "",
      relayEnabled: false,
      relayHost: "0.0.0.0",
      relayPort: 8787,
      relayCustomUrl: "",
    },
    security: {
      appLockEnabled: false,
      pinHash: "",
      autoLockMinutes: 5,
    },
    developer: {
      perfOverlay: false,
      replayMode: "newest",
    },
    savedMessages: [],
  };
}
