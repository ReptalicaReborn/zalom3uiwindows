/**
 * M3E SettingsView: all 8 desktop settings subpages:
 *  1. Appearance (with live MiniChatPreview + 5-click "4x faster mode" Easter egg!)
 *  2. Privacy & Security (with App Lock PIN setup)
 *  3. Notifications & Calls
 *  4. Chats
 *  5. Extras (all 17 sections)
 *  6. Connection (This PC / Remote server + Relay to Android with scannable QR card
 *     & LAN/Tailscale/Custom URL switcher + Eco Tray Mode + Autostart)
 *  7. Account (History Sync / Restart core / Logout)
 *  8. Developer (Perf Overlay + Call/Replay/Socket/Startup logs)
 */
import { useEffect, useState } from "preact/hooks";
import { Icon, type IconName } from "../components/Icons";
import {
  Avatar,
  ConnectedButtonGroup,
  ExpressiveSettingsGroup,
  FourXBadge,
  M3Switch,
  SectionHeader,
  SettingsRow,
} from "../components/M3EPrimitives";
import type { ChatAccent, FontSizeScale, ThemeMode } from "../state/models";
import type { AppStore, StoreState } from "../state/store";
import { ACCENT_ORDER, ACCENT_PALETTES } from "../theme/tokens";
import { hashPin } from "./AppLockOverlay";
import { ExtrasView } from "./ExtrasView";

const NAV_ITEMS: Array<{ id: string; label: string; icon: IconName }> = [
  { id: "appearance", label: "Appearance", icon: "palette" },
  { id: "privacy", label: "Privacy & Security", icon: "shield" },
  { id: "notifications", label: "Notifications & Calls", icon: "notifications" },
  { id: "chats", label: "Chats", icon: "chat" },
  { id: "extras", label: "Extras", icon: "auto_awesome" },
  { id: "connection", label: "Connection & Relay", icon: "devices" },
  { id: "account", label: "Account", icon: "account" },
  { id: "developer", label: "Developer", icon: "code" },
];

export function SettingsView({
  store,
  state,
  onClose,
}: {
  store: AppStore;
  state: StoreState;
  onClose: () => void;
}) {
  const section = state.settingsSection || "appearance";
  const ap = state.settings.appearance;
  const conn = state.settings.connection;
  const sec = state.settings.security;
  const dev = state.settings.developer;
  const relay = state.relayStatus;

  const [previewClicks, setPreviewClicks] = useState(0);
  const [pinDraft, setPinDraft] = useState("");
  const [remoteUrl, setRemoteUrl] = useState(conn.remoteUrl);
  const [remoteToken, setRemoteToken] = useState(conn.remoteToken);
  const [relayHost, setRelayHost] = useState(conn.relayHost || "0.0.0.0");
  const [relayPort, setRelayPort] = useState(String(conn.relayPort || 8787));
  const [relayCustomUrl, setRelayCustomUrl] = useState(conn.relayCustomUrl || "");
  const [selectedRelayUrl, setSelectedRelayUrl] = useState(relay?.selectedUrl || "");
  const [activeLogTab, setActiveLogTab] = useState<"startup" | "replay" | "socket" | "call">("startup");
  const [logContent, setLogContent] = useState("");

  useEffect(() => {
    if (section === "connection") {
      void store.refreshRelayAndSchedules();
    }
  }, [section]);

  useEffect(() => {
    if (relay?.selectedUrl && !selectedRelayUrl) {
      setSelectedRelayUrl(relay.selectedUrl);
    }
  }, [relay?.selectedUrl]);

  useEffect(() => {
    if (section !== "developer") return;
    const loadLog = async () => {
      try {
        if (activeLogTab === "startup") setLogContent(await store.client.getStartupLog());
        else if (activeLogTab === "replay") setLogContent(await store.client.getReplayLog());
        else if (activeLogTab === "socket") setLogContent(await store.client.getSocketLog());
        else setLogContent(await store.client.getCallLog());
      } catch (e) {
        setLogContent(e instanceof Error ? e.message : "Could not load log");
      }
    };
    void loadLog();
  }, [section, activeLogTab]);

  const handleMiniPreviewClick = () => {
    const next = previewClicks + 1;
    setPreviewClicks(next);
    if (next >= 5) {
      setPreviewClicks(0);
      const nextUltra = !ap.ultraExpressive;
      void store.updateSettings((s) => ({
        ...s,
        appearance: { ...s.appearance, ultraExpressive: nextUltra },
      }));
      store.showSnackbar(
        nextUltra ? "🎉 4x faster mode unlocked!" : "Returned to standard expressive sizing",
      );
    }
  };

  const applyRelayConfig = async (enabled: boolean, regenerateToken = false) => {
    const port = Math.max(1024, Math.min(65535, Number(relayPort) || 8787));
    try {
      const next = await store.client.relayConfigure({
        enabled,
        host: relayHost.trim() || "0.0.0.0",
        port,
        customUrl: relayCustomUrl.trim() || undefined,
        regenerateToken,
      });
      await store.updateSettings((s) => ({
        ...s,
        connection: {
          ...s.connection,
          relayEnabled: enabled,
          relayHost: relayHost.trim() || "0.0.0.0",
          relayPort: port,
          relayCustomUrl: relayCustomUrl.trim(),
        },
      }));
      await store.refreshRelayAndSchedules();
      setSelectedRelayUrl(next.selectedUrl);
      store.showSnackbar(enabled ? "Relay server updated" : "Relay server stopped");
    } catch (e) {
      store.showSnackbar(e instanceof Error ? e.message : "Relay configuration failed");
    }
  };

  const switchRelayQrUrl = async (url: string) => {
    setSelectedRelayUrl(url);
    try {
      await store.client.relayGetQr(url);
      await store.refreshRelayAndSchedules();
    } catch {
      // ignore
    }
  };

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 800,
        background: "var(--md-background)",
        display: "flex",
        flexDirection: "column",
      }}
    >
      {/* Top Bar */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: "10px",
          padding: "10px 18px",
          borderBottom: "1px solid color-mix(in srgb, var(--md-outline-variant) 50%, transparent)",
        }}
      >
        <button type="button" class="m3-icon-btn" aria-label="Close settings" onClick={onClose}>
          <Icon name="back" size={22} />
        </button>
        <span class="t-title-lg" style={{ flex: 1 }}>
          Settings
        </span>
        {ap.ultraExpressive && <FourXBadge size={44} compact />}
      </div>

      <div class="settings-shell" style={{ flex: 1, minHeight: 0 }}>
        {/* Left Navigation */}
        <nav class="settings-nav">
          {NAV_ITEMS.map((item) => (
            <button
              key={item.id}
              type="button"
              class={`settings-nav-item${section === item.id ? " active" : ""}`}
              onClick={() => store.setSettingsSection(item.id)}
            >
              <Icon name={item.icon} size={20} />
              <span>{item.label}</span>
            </button>
          ))}
        </nav>

        {/* Content Pane */}
        <div class="settings-content">
          <div class="settings-content-inner">
            {/* 1. APPEARANCE */}
            {section === "appearance" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Appearance
                </h2>

                {/* Live MiniChatPreview (5-click 4x faster Easter egg!) */}
                <div
                  onClick={handleMiniPreviewClick}
                  title="Live chat preview"
                  style={{
                    position: "relative",
                    padding: "18px",
                    borderRadius: "24px",
                    background: "var(--chat-bg)",
                    border: "1px solid var(--md-outline-variant)",
                    cursor: "pointer",
                    display: "flex",
                    flexDirection: "column",
                    gap: "8px",
                    overflow: "hidden",
                  }}
                >
                  <div
                    style={{
                      alignSelf: "flex-start",
                      padding: "8px 13px",
                      borderRadius: "20px 20px 20px 4px",
                      background: "var(--chat-incoming)",
                      color: "var(--chat-on-incoming)",
                      fontSize: "14px",
                    }}
                  >
                    Chào buổi sáng! Giao diện M3E mới đẹp quá 😍
                  </div>
                  <div
                    style={{
                      alignSelf: "flex-end",
                      padding: "8px 13px",
                      borderRadius: "20px 20px 4px 20px",
                      background: "var(--chat-outgoing)",
                      color: "var(--chat-on-outgoing)",
                      fontSize: "14px",
                    }}
                  >
                    Cảm ơn nhé! Bật thử ReptDoc Gold hoặc AMOLED xem ✨
                  </div>
                  {ap.ultraExpressive && (
                    <div style={{ position: "absolute", right: "14px", top: "10px" }}>
                      <FourXBadge size={64} />
                    </div>
                  )}
                </div>

                {/* Theme mode */}
                <div>
                  <SectionHeader text="Theme" accent />
                  <ConnectedButtonGroup<ThemeMode>
                    value={ap.themeMode}
                    onChange={(themeMode) =>
                      void store.updateSettings((s) => ({
                        ...s,
                        appearance: { ...s.appearance, themeMode },
                      }))
                    }
                    options={[
                      { value: "system", label: "System" },
                      { value: "light", label: "Light" },
                      { value: "dark", label: "Dark" },
                    ]}
                  />
                </div>

                {/* Accent Swatches */}
                <div>
                  <SectionHeader text="Chat accent" accent />
                  <div style={{ display: "flex", flexWrap: "wrap", gap: "12px", padding: "6px 4px" }}>
                    {ACCENT_ORDER.map((id: ChatAccent) => {
                      const pal = ACCENT_PALETTES[id];
                      const selected = !ap.dynamicColor && ap.accent === id;
                      return (
                        <button
                          key={id}
                          type="button"
                          onClick={() =>
                            void store.updateSettings((s) => ({
                              ...s,
                              appearance: { ...s.appearance, accent: id, dynamicColor: false },
                            }))
                          }
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            alignItems: "center",
                            gap: "4px",
                            background: "transparent",
                            border: "none",
                            cursor: "pointer",
                          }}
                        >
                          <span
                            class={`accent-swatch${selected ? " selected" : ""}`}
                            style={{ background: pal.swatch }}
                          >
                            {selected && <Icon name="check" size={18} color="#fff" />}
                          </span>
                          <span class="t-label-sm t-muted">{pal.label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>

                <ExpressiveSettingsGroup>
                  <SettingsRow
                    title="Use Windows System Accent"
                    subtitle={
                      state.systemAccent
                        ? `Dynamic tonal palette from ${state.systemAccent}`
                        : "Generate a tonal palette from your Windows accent color"
                    }
                    trailing={
                      <M3Switch
                        checked={ap.dynamicColor}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            appearance: { ...s.appearance, dynamicColor: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Pure black (AMOLED)"
                    subtitle="True #000000 background in dark mode with elevated surface ladder"
                    trailing={
                      <M3Switch
                        checked={ap.amoledBlack}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            appearance: { ...s.appearance, amoledBlack: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Tinted chat background"
                    subtitle="Subtly tint the conversation canvas with your accent color"
                    trailing={
                      <M3Switch
                        checked={ap.tintedBackground}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            appearance: { ...s.appearance, tintedBackground: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Compact chat list"
                    trailing={
                      <M3Switch
                        checked={ap.compactList}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            appearance: { ...s.appearance, compactList: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Reduced motion"
                    subtitle="Disable spring animations and wavy motion"
                    trailing={
                      <M3Switch
                        checked={ap.reducedMotion}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            appearance: { ...s.appearance, reducedMotion: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Font size"
                    trailing={
                      <select
                        class="m3-input"
                        style={{ width: "120px", padding: "6px 10px" }}
                        value={ap.fontSize}
                        onChange={(e) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            appearance: {
                              ...s.appearance,
                              fontSize: (e.target as HTMLSelectElement).value as FontSizeScale,
                            },
                          }))
                        }
                      >
                        <option value="small">Small</option>
                        <option value="normal">Normal</option>
                        <option value="large">Large</option>
                      </select>
                    }
                  />
                </ExpressiveSettingsGroup>
              </div>
            )}

            {/* 2. PRIVACY & SECURITY */}
            {section === "privacy" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Privacy & Security
                </h2>
                <ExpressiveSettingsGroup>
                  <SettingsRow
                    title="App Lock (Passcode)"
                    subtitle="Require a passcode when opening Zalỏ or after inactivity"
                    trailing={
                      <M3Switch
                        checked={sec.appLockEnabled}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            security: { ...s.security, appLockEnabled: v },
                          }))
                        }
                      />
                    }
                  />
                  <div class="m3-settings-item" style={{ gap: "10px" }}>
                    <input
                      type="password"
                      class="m3-input"
                      placeholder={sec.pinHash ? "Enter new passcode to change…" : "Set passcode…"}
                      value={pinDraft}
                      onInput={(e) => setPinDraft((e.target as HTMLInputElement).value)}
                    />
                    <button
                      type="button"
                      class="m3-btn m3-btn-tonal"
                      disabled={pinDraft.trim().length < 4}
                      onClick={() => {
                        void store.updateSettings((s) => ({
                          ...s,
                          security: {
                            ...s.security,
                            appLockEnabled: true,
                            pinHash: hashPin(pinDraft.trim()),
                          },
                        }));
                        setPinDraft("");
                        store.showSnackbar("App Lock passcode updated");
                      }}
                    >
                      Save PIN
                    </button>
                  </div>
                  {sec.appLockEnabled && (
                    <SettingsRow
                      title="Lock now"
                      leading={<Icon name="lock" size={20} />}
                      onClick={() => {
                        onClose();
                        store.lockNow();
                      }}
                    />
                  )}
                </ExpressiveSettingsGroup>
              </div>
            )}

            {/* 3. NOTIFICATIONS & CALLS */}
            {section === "notifications" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Notifications & Calls
                </h2>
                <ExpressiveSettingsGroup>
                  <SettingsRow
                    title="Windows desktop notifications"
                    subtitle="Show toast notifications for new messages & incoming calls"
                    trailing={
                      <M3Switch
                        checked={state.settings.extras.desktopNotifications}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            extras: { ...s.extras, desktopNotifications: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Notification sound"
                    trailing={
                      <M3Switch
                        checked={state.settings.extras.notificationSound}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            extras: { ...s.extras, notificationSound: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Enable call recording"
                    subtitle="Allow saving local WAV recordings during calls"
                    trailing={
                      <M3Switch
                        checked={state.settings.extras.callRecordingEnabled}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            extras: { ...s.extras, callRecordingEnabled: v },
                          }))
                        }
                      />
                    }
                  />
                </ExpressiveSettingsGroup>
              </div>
            )}

            {/* 4. CHATS */}
            {section === "chats" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Chats
                </h2>
                <ExpressiveSettingsGroup>
                  <SettingsRow
                    title="Enter to send"
                    subtitle="Press Enter to send, Shift+Enter for a new line"
                    trailing={
                      <M3Switch
                        checked={state.settings.extras.enterToSend}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            extras: { ...s.extras, enterToSend: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Double-click message to ❤️ react"
                    trailing={
                      <M3Switch
                        checked={state.settings.extras.doubleClickHeart}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            extras: { ...s.extras, doubleClickHeart: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="One-click OTP copy cards"
                    trailing={
                      <M3Switch
                        checked={state.settings.extras.showOtpCopyCard}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            extras: { ...s.extras, showOtpCopyCard: v },
                          }))
                        }
                      />
                    }
                  />
                </ExpressiveSettingsGroup>
              </div>
            )}

            {/* 5. EXTRAS */}
            {section === "extras" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "16px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Extras
                </h2>
                <ExtrasView store={store} state={state} />
              </div>
            )}

            {/* 6. CONNECTION & RELAY TO ANDROID */}
            {section === "connection" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Connection & Relay
                </h2>

                <div>
                  <SectionHeader text="Core mode" accent />
                  <ConnectedButtonGroup
                    value={conn.mode}
                    onChange={(mode) =>
                      void store.switchConnectionMode(mode, remoteUrl, remoteToken)
                    }
                    options={[
                      { value: "embedded", label: "This PC (Embedded Rust core)" },
                      { value: "remote", label: "Remote server" },
                    ]}
                  />
                </div>

                {conn.mode === "remote" && (
                  <ExpressiveSettingsGroup>
                    <div class="m3-settings-item" style={{ flexDirection: "column", alignItems: "stretch", gap: "10px" }}>
                      <label class="t-label-md t-muted">Server URL</label>
                      <input
                        type="url"
                        class="m3-input"
                        value={remoteUrl}
                        placeholder="http://192.168.1.42:8787"
                        onInput={(e) => setRemoteUrl((e.target as HTMLInputElement).value)}
                      />
                      <label class="t-label-md t-muted">Bearer token (optional)</label>
                      <input
                        type="password"
                        class="m3-input"
                        value={remoteToken}
                        placeholder="Relay token"
                        onInput={(e) => setRemoteToken((e.target as HTMLInputElement).value)}
                      />
                      <div>
                        <button
                          type="button"
                          class="m3-btn m3-btn-filled"
                          onClick={() => void store.switchConnectionMode("remote", remoteUrl, remoteToken)}
                        >
                          Connect to remote server
                        </button>
                      </div>
                    </div>
                  </ExpressiveSettingsGroup>
                )}

                {/* Relay to Android */}
                <div>
                  <SectionHeader text="Relay to Android" accent />
                  <ExpressiveSettingsGroup>
                    <SettingsRow
                      title="Enable Relay server"
                      subtitle={
                        relay?.running
                          ? `Running on ${relay.host}:${relay.port} · ${relay.connectedClients} client(s) connected`
                          : "Let Zalỏ Android connect through this PC without kicking your session"
                      }
                      trailing={
                        <M3Switch
                          checked={Boolean(relay?.enabled)}
                          onChange={(enabled) => void applyRelayConfig(enabled, false)}
                        />
                      }
                    />

                    {relay && (
                      <div
                        class="m3-settings-item"
                        style={{ flexDirection: "column", alignItems: "stretch", gap: "14px" }}
                      >
                        {/* URL switcher pills (LAN / Tailscale / Custom) */}
                        {relay.urls.length > 0 && (
                          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
                            {relay.urls.map((cand) => (
                              <button
                                key={cand.url}
                                type="button"
                                class={`m3-chip${selectedRelayUrl === cand.url ? " selected" : ""}`}
                                onClick={() => void switchRelayQrUrl(cand.url)}
                              >
                                <Icon name="wifi" size={14} />
                                {cand.label} ({cand.url})
                              </button>
                            ))}
                          </div>
                        )}

                        {/* Scannable Relay QR Card */}
                        {relay.enabled && relay.qrSvg && (
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              gap: "20px",
                              flexWrap: "wrap",
                            }}
                          >
                            <div
                              class="qr-card"
                              style={{ width: "210px", height: "210px", padding: "12px" }}
                              dangerouslySetInnerHTML={{ __html: relay.qrSvg }}
                            />
                            <div style={{ flex: 1, minWidth: "200px", display: "flex", flexDirection: "column", gap: "8px" }}>
                              <div class="t-title-md">Scan with Zalỏ Android</div>
                              <div class="t-body-sm t-muted">
                                Open Zalỏ Android → Settings → Connection → Scan Pairing QR to
                                share this PC’s Zalo session seamlessly.
                              </div>
                              <div
                                class="t-label-sm"
                                style={{
                                  fontFamily: "var(--font-mono)",
                                  padding: "8px 10px",
                                  borderRadius: "10px",
                                  background: "var(--md-surface-container)",
                                  wordBreak: "break-all",
                                  userSelect: "text",
                                }}
                              >
                                {relay.pairingUri}
                              </div>
                              <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
                                <button
                                  type="button"
                                  class="m3-btn m3-btn-tonal"
                                  style={{ padding: "7px 14px", fontSize: "13px" }}
                                  onClick={() => {
                                    void navigator.clipboard?.writeText(relay.pairingUri);
                                    store.showSnackbar("Copied pairing URI");
                                  }}
                                >
                                  <Icon name="copy" size={15} /> Copy URI
                                </button>
                                <button
                                  type="button"
                                  class="m3-btn m3-btn-outlined"
                                  style={{ padding: "7px 14px", fontSize: "13px" }}
                                  onClick={() => void applyRelayConfig(true, true)}
                                >
                                  <Icon name="refresh" size={15} /> Rotate token
                                </button>
                              </div>
                            </div>
                          </div>
                        )}

                        <div style={{ display: "grid", gridTemplateColumns: "1fr 110px", gap: "8px" }}>
                          <input
                            type="text"
                            class="m3-input"
                            placeholder="Bind host (e.g. 0.0.0.0)"
                            value={relayHost}
                            onInput={(e) => setRelayHost((e.target as HTMLInputElement).value)}
                          />
                          <input
                            type="number"
                            class="m3-input"
                            placeholder="8787"
                            value={relayPort}
                            onInput={(e) => setRelayPort((e.target as HTMLInputElement).value)}
                          />
                        </div>
                        <div style={{ display: "flex", gap: "8px" }}>
                          <input
                            type="url"
                            class="m3-input"
                            placeholder="Custom external URL (Tailscale / DDNS, optional)"
                            value={relayCustomUrl}
                            onInput={(e) => setRelayCustomUrl((e.target as HTMLInputElement).value)}
                          />
                          <button
                            type="button"
                            class="m3-btn m3-btn-tonal"
                            onClick={() => void applyRelayConfig(Boolean(relay.enabled), false)}
                          >
                            Apply
                          </button>
                        </div>
                        {relay.error && (
                          <div class="t-body-sm" style={{ color: "var(--md-error)" }}>
                            {relay.error}
                          </div>
                        )}
                      </div>
                    )}
                  </ExpressiveSettingsGroup>
                </div>

                {/* Desktop Background / Autostart */}
                <div>
                  <SectionHeader text="Windows background behavior" accent />
                  <ExpressiveSettingsGroup>
                    <SettingsRow
                      title="Eco Tray Mode"
                      subtitle="Keep the Rust core & Relay running in the system tray with low RAM usage"
                      trailing={
                        <M3Switch
                          checked={state.settings.extras.ecoTrayMode}
                          onChange={(v) =>
                            void store.updateSettings((s) => ({
                              ...s,
                              extras: { ...s.extras, ecoTrayMode: v },
                            }))
                          }
                        />
                      }
                    />
                    <SettingsRow
                      title="Launch Zalỏ at Windows startup"
                      trailing={
                        <M3Switch
                          checked={state.settings.extras.launchAtStartup}
                          onChange={(v) =>
                            void store.updateSettings((s) => ({
                              ...s,
                              extras: { ...s.extras, launchAtStartup: v },
                            }))
                          }
                        />
                      }
                    />
                  </ExpressiveSettingsGroup>
                </div>
              </div>
            )}

            {/* 7. ACCOUNT */}
            {section === "account" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Account
                </h2>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: "14px",
                    padding: "16px",
                    borderRadius: "24px",
                    background: "var(--md-surface-container-low)",
                  }}
                >
                  <Avatar
                    name={state.status.ownName || "User"}
                    url={state.status.ownAvatar || undefined}
                    avatarKey={state.status.ownId || "self"}
                    size={56}
                  />
                  <div>
                    <div class="t-title-lg">{state.status.ownName || "Not signed in"}</div>
                    <div class="t-body-sm t-muted">
                      State: {state.status.state} · Transport: {state.transportKind}
                    </div>
                  </div>
                </div>

                <ExpressiveSettingsGroup>
                  <SettingsRow
                    title="History Sync"
                    subtitle="Sync older chats and messages from mobile Zalo"
                    leading={<Icon name="history" size={20} />}
                    trailing={<Icon name="chevron_right" size={18} />}
                    onClick={() => store.setActiveModal("history_sync")}
                  />
                  <SettingsRow
                    title="Restart embedded core"
                    subtitle="Re-initializes the local Rust core without logging out"
                    leading={<Icon name="refresh" size={20} />}
                    onClick={() =>
                      void store.client
                        .getTransport()
                        .restart()
                        .then(() => store.showSnackbar("Core restarted"))
                    }
                  />
                  <SettingsRow
                    title="Log out"
                    subtitle="Disconnect this PC from your Zalo account"
                    leading={<Icon name="logout" size={20} color="var(--md-error)" />}
                    onClick={() => {
                      if (window.confirm("Log out of Zalỏ on this PC?")) {
                        void store.client.logout().then(() => {
                          onClose();
                          store.showSnackbar("Logged out");
                        });
                      }
                    }}
                  />
                </ExpressiveSettingsGroup>
              </div>
            )}

            {/* 8. DEVELOPER */}
            {section === "developer" && (
              <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
                <h2 class="t-headline-sm" style={{ margin: 0 }}>
                  Developer & Diagnostics
                </h2>
                <ExpressiveSettingsGroup>
                  <SettingsRow
                    title="Performance overlay"
                    subtitle="Show FPS, memory, and event counter badge"
                    trailing={
                      <M3Switch
                        checked={dev.perfOverlay}
                        onChange={(v) =>
                          void store.updateSettings((s) => ({
                            ...s,
                            developer: { ...s.developer, perfOverlay: v },
                          }))
                        }
                      />
                    }
                  />
                  <SettingsRow
                    title="Replay sync mode"
                    trailing={
                      <select
                        class="m3-input"
                        style={{ width: "130px", padding: "6px 10px" }}
                        value={dev.replayMode}
                        onChange={(e) => {
                          const mode = (e.target as HTMLSelectElement).value as "null" | "newest" | "page";
                          void store.updateSettings((s) => ({
                            ...s,
                            developer: { ...s.developer, replayMode: mode },
                          }));
                          void store.client.setReplayMode(mode).catch(() => {});
                        }}
                      >
                        <option value="newest">newest</option>
                        <option value="page">page</option>
                        <option value="null">null</option>
                      </select>
                    }
                  />
                </ExpressiveSettingsGroup>

                <div>
                  <SectionHeader text="Diagnostic logs" accent />
                  <div style={{ marginBottom: "10px" }}>
                    <ConnectedButtonGroup
                      value={activeLogTab}
                      onChange={setActiveLogTab}
                      options={[
                        { value: "startup", label: "Startup" },
                        { value: "replay", label: "Replay" },
                        { value: "socket", label: "Socket" },
                        { value: "call", label: "Calls" },
                      ]}
                    />
                  </div>
                  <pre
                    style={{
                      margin: 0,
                      padding: "14px",
                      borderRadius: "18px",
                      background: "var(--md-surface-container)",
                      fontFamily: "var(--font-mono)",
                      fontSize: "12px",
                      maxHeight: "280px",
                      overflow: "auto",
                      whiteSpace: "pre-wrap",
                      userSelect: "text",
                    }}
                  >
                    {logContent || "(empty)"}
                  </pre>
                  <div style={{ display: "flex", gap: "8px", marginTop: "10px" }}>
                    <button
                      type="button"
                      class="m3-btn m3-btn-tonal"
                      onClick={() => {
                        void navigator.clipboard?.writeText(logContent);
                        store.showSnackbar("Copied log");
                      }}
                    >
                      <Icon name="copy" size={16} /> Copy log
                    </button>
                    {activeLogTab !== "startup" && (
                      <button
                        type="button"
                        class="m3-btn m3-btn-outlined"
                        onClick={async () => {
                          if (activeLogTab === "replay") await store.client.clearReplayLog();
                          if (activeLogTab === "socket") await store.client.clearSocketLog();
                          if (activeLogTab === "call") await store.client.clearCallLog();
                          setLogContent("");
                          store.showSnackbar("Cleared log");
                        }}
                      >
                        Clear
                      </button>
                    )}
                  </div>
                </div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
