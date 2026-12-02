/**
 * Wide Desktop Two-Pane Split View:
 *  - Left: ThreadListPane (320-440px)
 *  - VerticalDivider
 *  - Right: ChatPane (plus optional ChatInfoPane) or NoChatSelected pill
 *  - Responsive collapse to single pane < 700px
 */
import { Icon } from "../components/Icons";
import { threadKey } from "../state/models";
import type { AppStore, StoreState } from "../state/store";
import { ChatInfoPane } from "./ChatInfoPane";
import { ChatPane } from "./ChatPane";
import { ThreadListPane } from "./ThreadListPane";

export interface TwoPaneHomeProps {
  store: AppStore;
  state: StoreState;
  isDark: boolean;
  searchInputRef: { current: HTMLInputElement | null };
  inChatSearchOpen: boolean;
  onSetInChatSearchOpen: (open: boolean) => void;
}

export function TwoPaneHome({
  store,
  state,
  isDark,
  searchInputRef,
  inChatSearchOpen,
  onSetInChatSearchOpen,
}: TwoPaneHomeProps) {
  const activeThreadSummary = state.activeThread
    ? state.threads.find((t) => threadKey(t) === threadKey(state.activeThread!)) ?? {
        id: state.activeThread.id,
        kind: state.activeThread.kind,
        name: state.activeThread.id,
        unread: 0,
      }
    : null;

  return (
    <div class={`app-shell${activeThreadSummary ? " mobile-has-chat" : ""}`}>
      <ThreadListPane store={store} state={state} searchInputRef={searchInputRef} />
      <div class="pane-divider" />
      <main class="right-pane">
        {activeThreadSummary ? (
          <>
            <ChatPane
              store={store}
              state={state}
              thread={activeThreadSummary}
              isDark={isDark}
              inChatSearchOpen={inChatSearchOpen}
              onSetInChatSearchOpen={onSetInChatSearchOpen}
            />
            {state.showChatInfo && (
              <ChatInfoPane
                store={store}
                state={state}
                thread={activeThreadSummary}
                onClose={() => store.setShowChatInfo(false)}
              />
            )}
          </>
        ) : (
          <div class="no-chat-selected">
            <div
              style={{
                width: "72px",
                height: "72px",
                borderRadius: "24px",
                background: "var(--md-primary-container)",
                color: "var(--md-on-primary-container)",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Icon name="chat" size={34} />
            </div>
            <div class="no-chat-pill">Select a conversation to start chatting</div>
            <div class="t-body-sm t-muted">
              Press <code>Ctrl+K</code> to search or <code>Ctrl+,</code> for Settings
            </div>
          </div>
        )}
      </main>
    </div>
  );
}
