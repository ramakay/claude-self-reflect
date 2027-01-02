import test from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import fs from "node:fs/promises";
import { mkdtemp } from "node:fs/promises";
import { createHash } from "node:crypto";
import path from "node:path";
import { createLocalTransport } from "./local-transport.mjs";
import { createWakeReceiver } from "./receiver.mjs";

const sessionId = "pi_session-1234";
const itemId = "b1_0123456789abcdef";
const request = (id = "request_0001", item = itemId, session = sessionId) => ({
  version: 1,
  request_id: id,
  item_id: item,
  session_id: session,
});

function readyState(overrides = {}) {
  return {
    mode: "tui",
    sessionId,
    idle: true,
    pendingMessages: false,
    editorText: "",
    approvalState: "clear",
    ...overrides,
  };
}

function memoryTransport({ beforeClaim } = {}) {
  const claims = new Set();
  let handler;
  return {
    claims,
    async listen(next) {
      handler = next;
      return async () => { handler = undefined; };
    },
    async claimOnce(id) {
      await beforeClaim?.();
      if (claims.has(id)) return false;
      claims.add(id);
      return true;
    },
    call(value) {
      assert.ok(handler, "receiver is listening");
      return handler(value);
    },
  };
}

function exactClaim(session, item, reqId) {
  return { authorized: true, sessionId: session, itemId: item, requestId: reqId };
}

test("explicit activation and TUI mode are required before listening", async () => {
  for (const options of [
    { enabled: false, mode: "tui", sessionId },
    { enabled: true, mode: "rpc", sessionId },
    { enabled: true, mode: "tui", sessionId: "" },
  ]) {
    const transport = memoryTransport();
    const receiver = createWakeReceiver({
      ...options,
      transport,
      readState: () => readyState(),
      authorizePendingClaim: () => exactClaim(sessionId, itemId, request().request_id),
      sendMessage() {},
    });
    assert.equal((await receiver.start()).started, false);
  }
});

test("one exact authorized idle wake uses custom sendMessage with triggerTurn", async () => {
  const transport = memoryTransport();
  const sent = [];
  let authorizationCalls = 0;
  const receiver = createWakeReceiver({
    enabled: true,
    mode: "tui",
    sessionId,
    transport,
    readState: () => readyState(),
    authorizePendingClaim: (claim) => {
      authorizationCalls += 1;
      return exactClaim(claim.sessionId, claim.itemId, claim.requestId);
    },
    sendMessage: (...args) => sent.push(args),
  });
  assert.deepEqual(await receiver.start(), { started: true });
  assert.deepEqual(await transport.call(request()), { status: "handoff_attempted", request_id: "request_0001" });
  assert.equal(authorizationCalls, 2);
  assert.equal(sent.length, 1);
  assert.equal(sent[0][0].customType, "csr.bridge.wake");
  assert.equal(sent[0][0].content, `CSR bridge item ${itemId} is pending. Read it using /usr/local/bin/csr-engine companion bridge read ${itemId}. Follow the room rules for any reply.`);
  assert.equal(sent[0][0].details.item_id, itemId);
  assert.deepEqual(sent[0][1], { triggerTurn: true });
  assert.deepEqual(await transport.call(request("request_0002")), { status: "duplicate", request_id: "request_0002" });
  assert.equal(sent.length, 1, "same session/item cannot dispatch twice under a new request id");
  await receiver.stop();
});

test("identity, editor, busy, pending, and uncertain approval states refuse dispatch", async () => {
  const refusals = [
    ["not_interactive", readyState({ mode: "rpc" })],
    ["session_mismatch", readyState({ sessionId: "another-session" })],
    ["not_idle", readyState({ idle: false })],
    ["pending_work", readyState({ pendingMessages: true })],
    ["editor_not_empty", readyState({ editorText: "typed words" })],
    ["approval_or_modal_uncertain", readyState({ approvalState: "unknown" })],
    ["approval_or_modal_uncertain", readyState({ approvalState: "blocked" })],
  ];
  for (const [reason, state] of refusals) {
    const transport = memoryTransport();
    let sent = 0;
    const receiver = createWakeReceiver({
      enabled: true,
      mode: "tui",
      sessionId,
      transport,
      readState: () => state,
      authorizePendingClaim: (claim) => exactClaim(claim.sessionId, claim.itemId, claim.requestId),
      sendMessage: () => { sent += 1; },
    });
    await receiver.start();
    assert.deepEqual(await transport.call(request()), { status: "refused", reason });
    assert.equal(sent, 0);
  }
});

test("request cannot supply its own approval or authorization claim", async () => {
  const transport = memoryTransport();
  let sent = 0;
  const receiver = createWakeReceiver({
    enabled: true,
    mode: "tui",
    sessionId,
    transport,
    readState: () => readyState(),
    authorizePendingClaim: () => undefined,
    sendMessage: () => { sent += 1; },
  });
  await receiver.start();
  assert.deepEqual(await transport.call({ ...request(), approvalState: "clear" }), {
    status: "refused",
    reason: "bad_request_shape",
  });
  assert.deepEqual(await transport.call(request()), { status: "refused", reason: "no_local_pending_claim" });
  assert.equal(sent, 0);
});

test("readiness is checked again after the durable claim", async () => {
  let state = readyState();
  const transport = memoryTransport({ beforeClaim: () => { state = readyState({ idle: false }); } });
  let sent = 0;
  const receiver = createWakeReceiver({
    enabled: true,
    mode: "tui",
    sessionId,
    transport,
    readState: () => state,
    authorizePendingClaim: (claim) => exactClaim(claim.sessionId, claim.itemId, claim.requestId),
    sendMessage: () => { sent += 1; },
  });
  await receiver.start();
  assert.deepEqual(await transport.call(request()), { status: "refused", reason: "not_idle" });
  assert.equal(sent, 0);
});

test("different notes cannot race into an idle session", async () => {
  let release;
  const gate = new Promise((resolve) => { release = resolve; });
  const transport = memoryTransport({ beforeClaim: () => gate });
  let sent = 0;
  const receiver = createWakeReceiver({
    enabled: true,
    mode: "tui",
    sessionId,
    transport,
    readState: () => readyState(),
    authorizePendingClaim: (claim) => exactClaim(claim.sessionId, claim.itemId, claim.requestId),
    sendMessage: () => { sent += 1; },
  });
  await receiver.start();
  const first = transport.call(request());
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(await transport.call(request("request_0002", "b1_1123456789abcdef")), {
    status: "refused",
    reason: "another_dispatch_in_flight",
  });
  release();
  assert.equal((await first).status, "handoff_attempted");
  assert.equal(sent, 1);
});

test("local Unix transport is per-session, private, and claims an item once", async () => {
  const directory = await mkdtemp(`/tmp/csrpi-${process.pid}-`);
  const localSession = `pi_${process.pid}-session`;
  const localItem = "b1_abcdef0123456789";
  const socketPath = path.join(directory, `${createHash("sha256").update(localSession).digest("hex")}.sock`);
  const fakeFs = {
    mkdir: fs.mkdir.bind(fs),
    lstat: async (filename) => filename === socketPath ? { dev: 7, ino: 9 } : fs.lstat(filename),
    open: fs.open.bind(fs),
    unlink: async (filename) => { assert.equal(filename, socketPath); },
  };
  let server;
  const net = {
    createServer(handler) {
      server = {
        handler,
        once() {},
        removeListener() {},
        listen(address, callback) { this.address = address; callback(); },
        close(callback) { callback(); },
      };
      return server;
    },
  };
  try {
    const transport = await createLocalTransport({ directory, sessionId: localSession, net, fs: fakeFs });
    assert.ok(Buffer.byteLength(transport.address) <= 103, "fits macOS sun_path");
    assert.equal(await transport.claimOnce(localItem), true);
    assert.equal(await transport.claimOnce(localItem), false);
    const close = await transport.listen(async (value) => ({ status: "seen", session_id: value.session_id }));
    assert.equal(server.address, transport.address);
    const socket = new EventEmitter();
    let response;
    socket.setTimeout = () => {};
    socket.end = (value) => { response = JSON.parse(value); };
    socket.destroy = () => {};
    server.handler(socket);
    socket.emit("data", Buffer.from(`${JSON.stringify(request("request_local1", localItem, localSession))}\n`));
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(response, { status: "seen", session_id: localSession });
    await close();
  } finally {
    await fs.rm(directory, { recursive: true, force: true });
  }
});

test("unsupported named-pipe transport fails closed", async () => {
  await assert.rejects(
    createLocalTransport({ directory: "/tmp/csrpi-test", sessionId, platform: "win32" }),
    /named-pipe transport is not enabled/,
  );
});
