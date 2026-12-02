import { describe, expect, it } from "vitest";
import { fireEvent, render, waitFor } from "@testing-library/preact";
import { App } from "../App";
import { DemoTransport } from "../api/transport";
import { AppStore } from "../state/store";

describe("ApiClient, AppStore & DemoTransport integration", () => {
  it("bootstraps demo data, sends messages, votes on polls, and handles ServerEvents", async () => {
    const transport = new DemoTransport(false);
    const store = new AppStore(transport);
    await store.bootstrap();

    expect(store.getState().status.state).toBe("ready");
    expect(store.getState().threads.length).toBeGreaterThanOrEqual(4);

    // Open thread and send a text message
    await store.openThread({ kind: "user", id: "u-duc" });
    const beforeCount = store.getState().messagesByThread["user:u-duc"].length;
    await store.client.sendMessage("user", "u-duc", { text: "Xin chào M3E!" });
    expect(store.getState().messagesByThread["user:u-duc"].length).toBe(beforeCount + 1);

    // Test ServerEvents: typing, upload_progress, message_deleted, call lifecycle
    store.handleServerEvent({
      type: "typing",
      threadKind: "user",
      threadId: "u-duc",
      uid: "u-duc",
      name: "Nguyễn Đức",
    });
    expect(store.getState().typingByThread["user:u-duc"]?.name).toBe("Nguyễn Đức");

    store.handleServerEvent({
      type: "upload_progress",
      threadKind: "user",
      threadId: "u-duc",
      uploadId: "up-1",
      sent: 500,
      total: 1000,
      done: false,
    });
    expect(store.getState().uploadsByThread["user:u-duc"]?.sent).toBe(500);
    store.handleServerEvent({
      type: "upload_progress",
      threadKind: "user",
      threadId: "u-duc",
      uploadId: "up-1",
      sent: 1000,
      total: 1000,
      done: true,
    });
    expect(store.getState().uploadsByThread["user:u-duc"]).toBeUndefined();

    // Call events
    store.handleServerEvent({
      type: "call_incoming",
      call: { callId: "c1", callerId: "u-linh", callerName: "Thùy Linh", video: true },
    });
    expect(store.getState().incomingCall?.callId).toBe("c1");

    store.handleServerEvent({
      type: "call_connected",
      callId: "c1",
      callerId: "u-linh",
      callerName: "Thùy Linh",
      video: true,
      connectedAt: Date.now(),
    });
    expect(store.getState().currentCall?.state).toBe("connected");
    expect(store.getState().incomingCall).toBeNull();

    store.handleServerEvent({ type: "call_ended", callId: "c1", act: "ended" });
    expect(store.getState().currentCall).toBeNull();

    // Poll voting
    const voted = await store.client.votePoll(901, [1, 2]);
    expect(voted.myVotes).toEqual([1, 2]);
  });

  it("renders TwoPaneHome, unlocks 4x Easter egg via 5 clicks on MiniChatPreview, and displays Relay QR", async () => {
    const store = new AppStore(new DemoTransport(false));
    const { getByText, getByTitle, findByText } = render(<App store={store} />);

    // Wait for bootstrap to render threads
    await findByText("Nguyễn Đức");

    // Open Settings -> Appearance
    fireEvent.click(getByTitle("Settings (Ctrl+,)"));
    const preview = await findByText("Chào buổi sáng! Giao diện M3E mới đẹp quá 😍");
    const previewBox = preview.parentElement!;
    for (let i = 0; i < 5; i++) {
      fireEvent.click(previewBox);
    }
    await waitFor(() => {
      expect(store.getState().settings.appearance.ultraExpressive).toBe(true);
    });

    // Switch to Connection & Relay tab and verify QR pairing URI renders
    fireEvent.click(getByText("Connection & Relay"));
    await findByText("Scan with Zalỏ Android");
  });

  it("renders LoginScreen when logged out and shows QR after clicking Get QR code", async () => {
    const store = new AppStore(new DemoTransport(true));
    const { findByText } = render(<App store={store} />);
    const btn = await findByText("Get QR code");
    fireEvent.click(btn);
    await findByText("Scan to log in");
  });
});
