/**
 * CreatePollModal & PollDetailModal (vote, add option, view voters, lock poll).
 */
import { useState } from "preact/hooks";
import { Icon } from "../components/Icons";
import { M3Dialog, M3Switch } from "../components/M3EPrimitives";
import type { PollDetail } from "../state/models";
import type { AppStore } from "../state/store";

export function CreatePollModal({
  groupId,
  store,
  onClose,
}: {
  groupId: string;
  store: AppStore;
  onClose: () => void;
}) {
  const [question, setQuestion] = useState("");
  const [options, setOptions] = useState(["", ""]);
  const [allowMultiple, setAllowMultiple] = useState(false);
  const [allowAddOptions, setAllowAddOptions] = useState(true);
  const [anonymous, setAnonymous] = useState(false);
  const [hideVotePreview, setHideVotePreview] = useState(false);

  const cleaned = Array.from(new Set(options.map((o) => o.trim()).filter(Boolean)));
  const valid = question.trim().length > 0 && cleaned.length >= 2;

  const submit = async () => {
    if (!valid) return;
    try {
      await store.client.createPoll(groupId, {
        question: question.trim(),
        options: cleaned,
        allowMultiple,
        allowAddOptions,
        anonymous,
        hideVotePreview,
      });
      store.showSnackbar("Poll created");
      onClose();
    } catch (e) {
      store.showSnackbar(e instanceof Error ? e.message : "Could not create poll");
    }
  };

  return (
    <M3Dialog
      title="Create Poll"
      onClose={onClose}
      actions={
        <>
          <button type="button" class="m3-btn m3-btn-text" onClick={onClose}>
            Cancel
          </button>
          <button type="button" class="m3-btn m3-btn-filled" disabled={!valid} onClick={() => void submit()}>
            Create
          </button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
        <input
          type="text"
          class="m3-input"
          placeholder="Ask a question…"
          value={question}
          onInput={(e) => setQuestion((e.target as HTMLInputElement).value)}
        />
        <div class="t-label-md t-muted">Options</div>
        {options.map((opt, idx) => (
          <div key={idx} style={{ display: "flex", gap: "6px" }}>
            <input
              type="text"
              class="m3-input"
              placeholder={`Option ${idx + 1}`}
              value={opt}
              onInput={(e) => {
                const val = (e.target as HTMLInputElement).value;
                setOptions((prev) => prev.map((x, i) => (i === idx ? val : x)));
              }}
            />
            {options.length > 2 && (
              <button
                type="button"
                class="m3-icon-btn"
                onClick={() => setOptions((prev) => prev.filter((_, i) => i !== idx))}
              >
                <Icon name="close" size={18} />
              </button>
            )}
          </div>
        ))}
        <button
          type="button"
          class="m3-btn m3-btn-tonal"
          onClick={() => setOptions((prev) => [...prev, ""])}
        >
          <Icon name="add" size={16} />
          Add option
        </button>

        <div style={{ display: "flex", flexDirection: "column", gap: "10px", marginTop: "6px" }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span class="t-body-md">Allow multiple choices</span>
            <M3Switch checked={allowMultiple} onChange={setAllowMultiple} />
          </div>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span class="t-body-md">Members can add options</span>
            <M3Switch checked={allowAddOptions} onChange={setAllowAddOptions} />
          </div>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span class="t-body-md">Anonymous voting</span>
            <M3Switch checked={anonymous} onChange={setAnonymous} />
          </div>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span class="t-body-md">Hide results until voted</span>
            <M3Switch checked={hideVotePreview} onChange={setHideVotePreview} />
          </div>
        </div>
      </div>
    </M3Dialog>
  );
}

export function PollDetailModal({
  poll,
  store,
  onClose,
}: {
  poll: PollDetail;
  store: AppStore;
  onClose: () => void;
}) {
  const [newOption, setNewOption] = useState("");

  const addOption = async () => {
    const trimmed = newOption.trim();
    if (!trimmed) return;
    await store.client.addPollOptions(poll.pollId, [trimmed]);
    setNewOption("");
    await store.loadPoll(poll.pollId);
  };

  return (
    <M3Dialog
      title={poll.question}
      onClose={onClose}
      actions={
        <>
          {poll.canClose && !poll.closed && (
            <button
              type="button"
              class="m3-btn m3-btn-danger"
              onClick={async () => {
                await store.client.lockPoll(poll.pollId);
                await store.loadPoll(poll.pollId);
                store.showSnackbar("Poll locked");
              }}
            >
              <Icon name="lock" size={16} />
              Lock poll
            </button>
          )}
          <button type="button" class="m3-btn m3-btn-filled" onClick={onClose}>
            Done
          </button>
        </>
      }
    >
      <div class="t-body-sm t-muted" style={{ marginBottom: "12px" }}>
        {poll.creatorName ? `Created by ${poll.creatorName} · ` : ""}
        {poll.totalVotes} vote(s)
        {poll.closed ? " · Closed" : ""}
      </div>

      <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
        {poll.options.map((opt) => (
          <div
            key={opt.id}
            style={{
              padding: "10px 12px",
              borderRadius: "14px",
              background: "var(--md-surface-container-low)",
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", fontWeight: 600 }}>
              <span>{opt.text}</span>
              <span class="t-tabular">{poll.resultsHidden ? "Hidden" : `${opt.votes} vote(s)`}</span>
            </div>
            {!poll.anonymous && !poll.resultsHidden && opt.voters && opt.voters.length > 0 && (
              <div class="t-body-sm t-muted" style={{ marginTop: "4px" }}>
                {opt.voters.map((v) => v.name || v.id).join(", ")}
              </div>
            )}
          </div>
        ))}
      </div>

      {poll.canAddOptions && !poll.closed && (
        <div style={{ display: "flex", gap: "8px", marginTop: "14px" }}>
          <input
            type="text"
            class="m3-input"
            placeholder="Add another option…"
            value={newOption}
            onInput={(e) => setNewOption((e.target as HTMLInputElement).value)}
          />
          <button
            type="button"
            class="m3-btn m3-btn-tonal"
            disabled={!newOption.trim()}
            onClick={() => void addOption()}
          >
            Add
          </button>
        </div>
      )}
    </M3Dialog>
  );
}
