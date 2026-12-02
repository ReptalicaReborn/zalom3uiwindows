/**
 * Settings → Extras: all 17 optional power-user sections matching Android `ExtrasSettings.kt`.
 */
import { useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import {
  ExpressiveSettingsGroup,
  M3Switch,
  SectionHeader,
  SettingsRow,
} from "../components/M3EPrimitives";
import type { ExtrasSettings } from "../state/models";
import type { AppStore, StoreState } from "../state/store";

export function ExtrasView({ store, state }: { store: AppStore; state: StoreState }) {
  const ex = state.settings.extras;
  const [newShortcut, setNewShortcut] = useState("");
  const [newReplyText, setNewReplyText] = useState("");
  const [newKeyword, setNewKeyword] = useState("");
  const [newCustomReact, setNewCustomReact] = useState("");
  const [backupPass, setBackupPass] = useState("");
  const [backupPath, setBackupPath] = useState("zalo_backup.zbak");

  const patchExtras = (patch: Partial<ExtrasSettings>) => {
    void store.updateSettings((s) => ({ ...s, extras: { ...s.extras, ...patch } }));
  };

  const patchCorePrivacy = (patch: Partial<Pick<ExtrasSettings, "keepRecalled" | "readReceipts" | "sendTyping">>) => {
    patchExtras(patch);
    void store.client.updatePrefs(patch).catch(() => {});
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "18px" }}>
      <p class="t-body-md t-muted" style={{ margin: 0 }}>
        Optional power features that extend Zalỏ beyond the official client.
      </p>

      {/* 1. Privacy */}
      <div>
        <SectionHeader text="Privacy" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Keep recalled messages"
            subtitle="Retain the original message locally when someone recalls it"
            trailing={
              <M3Switch
                checked={ex.keepRecalled}
                onChange={(v) => patchCorePrivacy({ keepRecalled: v })}
              />
            }
          />
          <SettingsRow
            title="Send read receipts"
            subtitle="Let others know when you have opened their messages"
            trailing={
              <M3Switch
                checked={ex.readReceipts}
                onChange={(v) => patchCorePrivacy({ readReceipts: v })}
              />
            }
          />
          <SettingsRow
            title="Send typing indicators"
            subtitle="Show “typing…” to the other person while composing"
            trailing={
              <M3Switch
                checked={ex.sendTyping}
                onChange={(v) => patchCorePrivacy({ sendTyping: v })}
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 2. Hide on screen */}
      <div>
        <SectionHeader text="Hide on screen" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Screen privacy mode"
            subtitle="Protect your screen in public or during screen sharing"
            trailing={
              <M3Switch
                checked={ex.screenPrivacy.enabled}
                onChange={(v) =>
                  patchExtras({ screenPrivacy: { ...ex.screenPrivacy, enabled: v } })
                }
              />
            }
          />
          <SettingsRow
            title="Blur message bubbles until clicked"
            trailing={
              <M3Switch
                checked={ex.screenPrivacy.blurMessages}
                disabled={!ex.screenPrivacy.enabled}
                onChange={(v) =>
                  patchExtras({ screenPrivacy: { ...ex.screenPrivacy, blurMessages: v } })
                }
              />
            }
          />
          <SettingsRow
            title="Hide avatars, names & previews"
            trailing={
              <M3Switch
                checked={ex.screenPrivacy.hideAvatars && ex.screenPrivacy.hideNames}
                disabled={!ex.screenPrivacy.enabled}
                onChange={(v) =>
                  patchExtras({
                    screenPrivacy: {
                      ...ex.screenPrivacy,
                      hideAvatars: v,
                      hideNames: v,
                      hidePreviews: v,
                    },
                  })
                }
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 3. Messages */}
      <div>
        <SectionHeader text="Messages" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Saved messages"
            subtitle={`${state.settings.savedMessages.length} bookmarked item(s)`}
            leading={<Icon name="bookmark" size={20} />}
            trailing={<Icon name="chevron_right" size={18} />}
            onClick={() => store.setActiveModal("saved_messages")}
          />
          <SettingsRow
            title="One-click OTP copy cards"
            subtitle="Highlight verification codes with an instant Copy button"
            trailing={
              <M3Switch
                checked={ex.showOtpCopyCard}
                onChange={(v) => patchExtras({ showOtpCopyCard: v })}
              />
            }
          />
          <SettingsRow
            title="Double-click to ❤️ react"
            trailing={
              <M3Switch
                checked={ex.doubleClickHeart}
                onChange={(v) => patchExtras({ doubleClickHeart: v })}
              />
            }
          />
          <SettingsRow
            title="Confirm before recalling"
            trailing={
              <M3Switch
                checked={ex.confirmRecall}
                onChange={(v) => patchExtras({ confirmRecall: v })}
              />
            }
          />
          <SettingsRow
            title="Custom reactions"
            subtitle={ex.customReactions.join("  ")}
            trailing={
              <div style={{ display: "flex", gap: "6px" }}>
                <input
                  type="text"
                  class="m3-input"
                  style={{ width: "68px", padding: "6px 10px" }}
                  placeholder="🔥"
                  value={newCustomReact}
                  onInput={(e) => setNewCustomReact((e.target as HTMLInputElement).value)}
                />
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  style={{ padding: "6px 12px" }}
                  onClick={() => {
                    const em = newCustomReact.trim();
                    if (!em) return;
                    patchExtras({ customReactions: Array.from(new Set([...ex.customReactions, em])) });
                    setNewCustomReact("");
                  }}
                >
                  Add
                </button>
              </div>
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 4. Labels */}
      <div>
        <SectionHeader text="Labels" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Show Zalo label filter chips"
            subtitle={`${state.labels.length} label(s) synced`}
            trailing={
              <M3Switch
                checked={ex.labelsEnabled}
                onChange={(v) => patchExtras({ labelsEnabled: v })}
              />
            }
          />
          <SettingsRow
            title="Collapse Official Accounts & ZNS"
            subtitle="Group banks and Official Accounts into a single collapsible row"
            trailing={
              <M3Switch
                checked={ex.collapseOfficialAccounts}
                onChange={(v) => patchExtras({ collapseOfficialAccounts: v })}
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 5. Quick replies */}
      <div>
        <SectionHeader text="Quick replies" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Enable /slash quick replies"
            subtitle="Type / in any chat composer to expand canned responses"
            trailing={
              <M3Switch
                checked={ex.quickRepliesEnabled}
                onChange={(v) => patchExtras({ quickRepliesEnabled: v })}
              />
            }
          />
          <div class="m3-settings-item" style={{ flexDirection: "column", alignItems: "stretch", gap: "10px" }}>
            <div style={{ display: "flex", gap: "6px" }}>
              <input
                type="text"
                class="m3-input"
                style={{ width: "110px" }}
                placeholder="shortcut"
                value={newShortcut}
                onInput={(e) => setNewShortcut((e.target as HTMLInputElement).value)}
              />
              <input
                type="text"
                class="m3-input"
                placeholder="Reply message…"
                value={newReplyText}
                onInput={(e) => setNewReplyText((e.target as HTMLInputElement).value)}
              />
              <button
                type="button"
                class="m3-btn m3-btn-tonal"
                onClick={() => {
                  const sc = newShortcut.trim().replace(/^\/+/, "");
                  const txt = newReplyText.trim();
                  if (!sc || !txt) return;
                  patchExtras({
                    quickReplies: [
                      ...ex.quickReplies,
                      { id: `qr-${Date.now()}`, shortcut: sc, text: txt },
                    ],
                  });
                  setNewShortcut("");
                  setNewReplyText("");
                }}
              >
                Add
              </button>
            </div>
            {ex.quickReplies.map((qr) => (
              <div key={qr.id} style={{ display: "flex", alignItems: "center", gap: "8px" }}>
                <span class="t-label-md" style={{ color: "var(--md-primary)", minWidth: "70px" }}>
                  /{qr.shortcut}
                </span>
                <span class="t-body-sm t-muted" style={{ flex: 1 }}>
                  {qr.text}
                </span>
                <button
                  type="button"
                  class="m3-icon-btn"
                  onClick={() =>
                    patchExtras({ quickReplies: ex.quickReplies.filter((x) => x.id !== qr.id) })
                  }
                >
                  <Icon name="delete" size={16} />
                </button>
              </div>
            ))}
          </div>
        </ExpressiveSettingsGroup>
      </div>

      {/* 6. Notes & reminders */}
      <div>
        <SectionHeader text="Notes & reminders" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Show private chat note banners"
            trailing={
              <M3Switch
                checked={ex.notesEnabled}
                onChange={(v) => patchExtras({ notesEnabled: v })}
              />
            }
          />
          <SettingsRow
            title="Message reminders"
            subtitle={`${state.reminders.length} active reminder(s)`}
            trailing={
              <M3Switch
                checked={ex.remindersEnabled}
                onChange={(v) => patchExtras({ remindersEnabled: v })}
              />
            }
          />
          {state.reminders.map((r) => (
            <SettingsRow
              key={r.id}
              title={`${r.threadName}: ${r.text}`}
              subtitle={new Date(r.remindAt).toLocaleString()}
              trailing={
                <button
                  type="button"
                  class="m3-icon-btn"
                  onClick={() =>
                    void store.client
                      .remindersRemove(r.id)
                      .then(() => store.refreshRelayAndSchedules())
                  }
                >
                  <Icon name="delete" size={18} />
                </button>
              }
            />
          ))}
        </ExpressiveSettingsGroup>
      </div>

      {/* 7. Translation */}
      <div>
        <SectionHeader text="Translation" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Inline message translation"
            subtitle="Adds Translate to the message menu"
            trailing={
              <M3Switch
                checked={ex.translationEnabled}
                onChange={(v) => patchExtras({ translationEnabled: v })}
              />
            }
          />
          <SettingsRow
            title="Target language"
            trailing={
              <select
                class="m3-input"
                style={{ width: "140px", padding: "6px 10px" }}
                value={ex.translationTargetLang}
                onChange={(e) =>
                  patchExtras({ translationTargetLang: (e.target as HTMLSelectElement).value })
                }
              >
                <option value="en">English (en)</option>
                <option value="vi">Tiếng Việt (vi)</option>
                <option value="ja">日本語 (ja)</option>
                <option value="ko">한국어 (ko)</option>
                <option value="zh">中文 (zh)</option>
              </select>
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 8. Alerts */}
      <div>
        <SectionHeader text="Alerts" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Quiet hours"
            subtitle={ex.quietHoursEnabled ? `${ex.quietStart} – ${ex.quietEnd}` : "Off"}
            trailing={
              <M3Switch
                checked={ex.quietHoursEnabled}
                onChange={(v) => patchExtras({ quietHoursEnabled: v })}
              />
            }
          />
          <SettingsRow
            title="Keyword alerts"
            subtitle={ex.alertKeywords.length ? ex.alertKeywords.join(", ") : "None configured"}
            trailing={
              <div style={{ display: "flex", gap: "6px" }}>
                <input
                  type="text"
                  class="m3-input"
                  style={{ width: "130px", padding: "6px 10px" }}
                  placeholder="urgent…"
                  value={newKeyword}
                  onInput={(e) => setNewKeyword((e.target as HTMLInputElement).value)}
                />
                <button
                  type="button"
                  class="m3-btn m3-btn-tonal"
                  style={{ padding: "6px 12px" }}
                  onClick={() => {
                    const kw = newKeyword.trim();
                    if (!kw) return;
                    patchExtras({ alertKeywords: Array.from(new Set([...ex.alertKeywords, kw])) });
                    setNewKeyword("");
                  }}
                >
                  Add
                </button>
              </div>
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 9. Notifications */}
      <div>
        <SectionHeader text="Notifications" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Hide message text in Windows toasts"
            subtitle="Show sender name only on desktop notifications"
            trailing={
              <M3Switch
                checked={ex.hideNotificationPreview}
                onChange={(v) => patchExtras({ hideNotificationPreview: v })}
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 10. Stickers */}
      <div>
        <SectionHeader text="Stickers" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Recent & Favorite stickers"
            subtitle={`${ex.recentStickers.length} recent · ${ex.favoriteStickers.length} favorites · ${ex.myStickers.length} custom`}
            trailing={
              <button
                type="button"
                class="m3-btn m3-btn-text"
                onClick={() => {
                  patchExtras({ recentStickers: [] });
                  store.showSnackbar("Cleared recent stickers");
                }}
              >
                Clear recent
              </button>
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 11. Scheduled messages */}
      <div>
        <SectionHeader text="Scheduled messages" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Scheduled send queue"
            subtitle={`${state.scheduledMessages.length} pending message(s)`}
            trailing={
              <M3Switch
                checked={ex.scheduledEnabled}
                onChange={(v) => patchExtras({ scheduledEnabled: v })}
              />
            }
          />
          {state.scheduledMessages.map((item) => (
            <SettingsRow
              key={item.id}
              title={`${item.threadName}: ${item.text}`}
              subtitle={`Sends at ${new Date(item.sendAt).toLocaleString()}`}
              trailing={
                <button
                  type="button"
                  class="m3-icon-btn"
                  onClick={() =>
                    void store.client
                      .scheduledRemove(item.id)
                      .then(() => store.refreshRelayAndSchedules())
                  }
                >
                  <Icon name="delete" size={18} />
                </button>
              }
            />
          ))}
        </ExpressiveSettingsGroup>
      </div>

      {/* 12. Call recording */}
      <div>
        <SectionHeader text="Call recording" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Enable call recording button"
            subtitle="Record call audio locally as WAV files"
            trailing={
              <M3Switch
                checked={ex.callRecordingEnabled}
                onChange={(v) => patchExtras({ callRecordingEnabled: v })}
              />
            }
          />
          <SettingsRow
            title="Auto-record calls"
            trailing={
              <M3Switch
                checked={ex.callRecordingAutoRecord}
                disabled={!ex.callRecordingEnabled}
                onChange={(v) => patchExtras({ callRecordingAutoRecord: v })}
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 13. Export */}
      <div>
        <SectionHeader text="Export" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Default chat export format"
            subtitle="Used when exporting conversations from Chat Info"
            trailing={
              <select
                class="m3-input"
                style={{ width: "130px", padding: "6px 10px" }}
                value={ex.defaultExportFormat}
                onChange={(e) =>
                  patchExtras({
                    defaultExportFormat: (e.target as HTMLSelectElement).value as "txt" | "html" | "json",
                  })
                }
              >
                <option value="html">HTML</option>
                <option value="txt">Plain Text</option>
                <option value="json">JSON</option>
              </select>
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 14. Chat wallpaper */}
      <div>
        <SectionHeader text="Chat wallpaper" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Default conversation wallpaper"
            trailing={
              <select
                class="m3-input"
                style={{ width: "150px", padding: "6px 10px" }}
                value={ex.defaultWallpaper}
                onChange={(e) =>
                  patchExtras({ defaultWallpaper: (e.target as HTMLSelectElement).value })
                }
              >
                <option value="none">None</option>
                <option value="dots">Subtle Dots</option>
                <option value="gradient_calm">Calm Tint</option>
                <option value="gradient_warm">Warm Gold</option>
              </select>
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 15. Data */}
      <div>
        <SectionHeader text="Data" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Data saver"
            subtitle="Defer high-resolution media previews until opened"
            trailing={
              <M3Switch
                checked={ex.dataSaver}
                onChange={(v) => patchExtras({ dataSaver: v })}
              />
            }
          />
          <SettingsRow
            title="Auto-download photos"
            trailing={
              <M3Switch
                checked={ex.autoDownloadPhotos}
                onChange={(v) => patchExtras({ autoDownloadPhotos: v })}
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 16. Desktop Widget & Tray */}
      <div>
        <SectionHeader text="Desktop & Tray" accent />
        <ExpressiveSettingsGroup>
          <SettingsRow
            title="Eco Tray Mode"
            subtitle="Keep Rust core & Relay alive while freeing WebView RAM when minimized to tray"
            trailing={
              <M3Switch
                checked={ex.ecoTrayMode}
                onChange={(v) => patchExtras({ ecoTrayMode: v })}
              />
            }
          />
          <SettingsRow
            title="Minimize to system tray on close"
            trailing={
              <M3Switch
                checked={ex.minimizeToTray}
                onChange={(v) => patchExtras({ minimizeToTray: v })}
              />
            }
          />
        </ExpressiveSettingsGroup>
      </div>

      {/* 17. Backup */}
      <div>
        <SectionHeader text="Encrypted Backup" accent />
        <ExpressiveSettingsGroup>
          <div class="m3-settings-item" style={{ flexDirection: "column", alignItems: "stretch", gap: "10px" }}>
            <div class="t-body-sm t-muted">
              Export or restore your local Zalỏ settings, saved messages, and cache encrypted with a password.
            </div>
            <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
              <input
                type="text"
                class="m3-input"
                style={{ flex: 1, minWidth: "160px" }}
                placeholder="Backup file path"
                value={backupPath}
                onInput={(e) => setBackupPath((e.target as HTMLInputElement).value)}
              />
              <input
                type="password"
                class="m3-input"
                style={{ flex: 1, minWidth: "140px" }}
                placeholder="Encryption password"
                value={backupPass}
                onInput={(e) => setBackupPass((e.target as HTMLInputElement).value)}
              />
            </div>
            <div style={{ display: "flex", gap: "8px" }}>
              <button
                type="button"
                class="m3-btn m3-btn-tonal"
                disabled={!backupPass.trim() || !backupPath.trim()}
                onClick={() =>
                  void store.client
                    .backupExport(backupPass, backupPath)
                    .then(() => store.showSnackbar("Backup exported"))
                    .catch((e) => store.showSnackbar(e instanceof Error ? e.message : "Export failed"))
                }
              >
                <Icon name="upload" size={16} /> Export backup
              </button>
              <button
                type="button"
                class="m3-btn m3-btn-outlined"
                disabled={!backupPass.trim() || !backupPath.trim()}
                onClick={() =>
                  void store.client
                    .backupRestore(backupPass, backupPath)
                    .then(() => store.showSnackbar("Backup restored"))
                    .catch((e) => store.showSnackbar(e instanceof Error ? e.message : "Restore failed"))
                }
              >
                <Icon name="download" size={16} /> Restore backup
              </button>
            </div>
          </div>
        </ExpressiveSettingsGroup>
      </div>
    </div>
  );
}
