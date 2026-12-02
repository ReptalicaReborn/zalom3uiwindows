/**
 * Root Zalỏ for Windows M3E Application:
 *  - Applies M3E theme tokens & watches system color-scheme preference
 *  - Global desktop keyboard shortcuts: Ctrl+K (search), Ctrl+F (in-chat search),
 *    Ctrl+, (settings), Esc (close modal/search)
 *  - Hosts Boot/Error Gate, LoginScreen, TwoPaneHome, SettingsView, Modals,
 *    CallOverlay, AppLockOverlay, Perf Monitor Overlay, and M3Snackbar
 */
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { Icon } from "./components/Icons";
import { ContainedLoadingIndicator, M3Snackbar } from "./components/M3EPrimitives";
import { isConnectingWithSavedSession, isSessionLoggedIn } from "./state/models";
import { appStore, useStore, type AppStore } from "./state/store";
import { applyThemeToElement, resolveThemeTokens } from "./theme/tokens";
import { AppLockOverlay } from "./screens/AppLockOverlay";
import { CallOverlay } from "./screens/CallOverlay";
import { ContactsModal } from "./screens/ContactsModal";
import { HistorySyncModal } from "./screens/HistorySyncModal";
import { LoginScreen } from "./screens/LoginScreen";
import { CreatePollModal } from "./screens/PollsModal";
import { SavedMessagesModal } from "./screens/SavedMessagesModal";
import { SettingsView } from "./screens/SettingsView";
import { TwoPaneHome } from "./screens/TwoPaneHome";

function PerfOverlay({ eventCount }: { eventCount: number }) {
  const [fps, setFps] = useState(60);
  useEffect(() => {
    let frames = 0;
    let last = performance.now();
    let raf = 0;
    const loop = (now: number) => {
      frames++;
      if (now - last >= 1000) {
        setFps(Math.round((frames * 1000) / (now - last)));
        frames = 0;
        last = now;
      }
      raf = requestAnimationFrame(loop);
    };
    raf = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <div class="perf-overlay">
      {fps} FPS · {eventCount} events
    </div>
  );
}

export function App({ store = appStore }: { store?: AppStore }) {
  const state = useStore(store);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [inChatSearchOpen, setInChatSearchOpen] = useState(false);

  // Bootstrap transport & session once on mount
  useEffect(() => {
    void store.bootstrap();
  }, [store]);

  // Watch OS dark/light theme changes
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onChange = (e: MediaQueryListEvent) => store.setSystemPrefersDark(e.matches);
    mq.addEventListener?.("change", onChange);
    return () => mq.removeEventListener?.("change", onChange);
  }, [store]);

  // Resolve and apply M3E theme tokens to <html>
  const resolvedTheme = useMemo(
    () =>
      resolveThemeTokens(
        state.settings.appearance,
        state.systemPrefersDark,
        state.systemAccent,
      ),
    [state.settings.appearance, state.systemPrefersDark, state.systemAccent],
  );

  useEffect(() => {
    applyThemeToElement(document.documentElement, resolvedTheme, state.settings.appearance);
  }, [resolvedTheme, state.settings.appearance]);

  // Desktop keyboard shortcuts (Ctrl+K, Ctrl+F, Ctrl+,, Esc)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        store.setActiveModal(null);
        searchInputRef.current?.focus();
      } else if (mod && e.key.toLowerCase() === "f" && state.activeThread) {
        e.preventDefault();
        setInChatSearchOpen(true);
      } else if (mod && e.key === ",") {
        e.preventDefault();
        store.setActiveModal(state.activeModal === "settings" ? null : "settings", "appearance");
      } else if (e.key === "Escape") {
        if (state.activeModal) {
          store.setActiveModal(null);
        } else if (inChatSearchOpen) {
          setInChatSearchOpen(false);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [store, state.activeThread, state.activeModal, inChatSearchOpen]);

  const showHome = isSessionLoggedIn(state.status) || isConnectingWithSavedSession(state.status);

  return (
    <>
      {state.booting ? (
        <div
          style={{
            height: "100%",
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            gap: "16px",
          }}
        >
          <ContainedLoadingIndicator label="Starting Zalỏ…" />
        </div>
      ) : state.bootError ? (
        <div
          style={{
            height: "100%",
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            padding: "32px",
            textAlign: "center",
            gap: "12px",
          }}
        >
          <Icon name="cloud_off" size={48} color="var(--md-error)" />
          <div class="t-title-lg">Can’t reach the core</div>
          <div class="t-body-md t-muted" style={{ maxWidth: "420px" }}>
            {state.bootError}
          </div>
          <div style={{ display: "flex", gap: "10px", marginTop: "8px" }}>
            <button
              type="button"
              class="m3-btn m3-btn-outlined"
              onClick={() => store.setActiveModal("settings", "connection")}
            >
              Settings
            </button>
            <button type="button" class="m3-btn m3-btn-filled" onClick={() => void store.bootstrap()}>
              Try again
            </button>
          </div>
        </div>
      ) : showHome ? (
        <TwoPaneHome
          store={store}
          state={state}
          isDark={resolvedTheme.dark}
          searchInputRef={searchInputRef}
          inChatSearchOpen={inChatSearchOpen}
          onSetInChatSearchOpen={setInChatSearchOpen}
        />
      ) : (
        <LoginScreen
          status={state.status}
          onLogin={() => void store.client.startQrLogin().catch(() => {})}
          onRetry={() => void store.client.retryNow().catch(() => {})}
          onSettings={() => store.setActiveModal("settings", "connection")}
        />
      )}

      {/* Modals */}
      {state.activeModal === "settings" && (
        <SettingsView store={store} state={state} onClose={() => store.setActiveModal(null)} />
      )}
      {state.activeModal === "contacts" && (
        <ContactsModal store={store} state={state} onClose={() => store.setActiveModal(null)} />
      )}
      {state.activeModal === "history_sync" && (
        <HistorySyncModal store={store} onClose={() => store.setActiveModal(null)} />
      )}
      {state.activeModal === "saved_messages" && (
        <SavedMessagesModal store={store} state={state} onClose={() => store.setActiveModal(null)} />
      )}
      {state.activeModal === "create_poll" && state.activeThread?.kind === "group" && (
        <CreatePollModal
          groupId={state.activeThread.id}
          store={store}
          onClose={() => store.setActiveModal(null)}
        />
      )}

      {/* Call Overlay */}
      <CallOverlay store={store} state={state} />

      {/* App Lock Gate */}
      {state.locked && (
        <AppLockOverlay
          expectedHash={state.settings.security.pinHash}
          onUnlock={() => store.unlock()}
        />
      )}

      {/* Developer Perf Overlay */}
      {state.settings.developer.perfOverlay && <PerfOverlay eventCount={state.eventCount} />}

      {/* Snackbar Host */}
      {state.snackbar && (
        <M3Snackbar
          message={state.snackbar.message}
          actionLabel={state.snackbar.actionLabel}
          onAction={state.snackbar.onAction}
          onDismiss={() => store.dismissSnackbar()}
        />
      )}
    </>
  );
}
