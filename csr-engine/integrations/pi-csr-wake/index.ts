import { execFileSync } from "node:child_process";
import { createLocalTransport } from "./local-transport.mjs";
import { createWakeReceiver } from "./receiver.mjs";

function bridge(cwd, sessionId, itemId, detach = false) {
  const args = ["companion", "bridge", "pi-receiver", "--session", sessionId];
  if (detach) args.push("--detach");
  else if (itemId) args.push("--check", itemId);
  return JSON.parse(execFileSync("/usr/local/bin/csr-engine", args, {
    cwd, timeout: 750, maxBuffer: 8192, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"],
  }));
}

export default function register(pi) {
  if (process.env.CSR_PI_WAKE_ENABLE !== "1" || typeof process.getuid !== "function") return;
  install(pi, bridge, "/tmp/csrpi-" + process.getuid());
}

// A local confirmation arms only the present interactive session. No terminal input.
export function install(pi, invoke, directory) {
  let receiver, current, sid, boundCwd, removeGuard, clear = false, blocked = 0, generation = 0;
  const stop = async () => {
    generation++;
    const old = receiver, session = sid, cwd = boundCwd;
    current = sid = receiver = boundCwd = undefined;
    if (session) {
      if (process.env.CSR_PI_WAKE_SESSION === session) delete process.env.CSR_PI_WAKE_SESSION;
      try {
        invoke(cwd, session, undefined, true);
      } catch {
        // Clearing the live session selector and socket also fences a stale DB seat.
      }
    }
    clear = false;
    try { removeGuard?.(); } catch { /* the UI already went away */ }
    removeGuard = undefined;
    await old?.stop();
  };
  const sessionOf = ctx => ctx?.sessionManager?.getSessionId?.();
  const update = (_event, ctx) => { if (sessionOf(ctx) === sid) current = ctx; };
  pi.on("agent_start", update);
  pi.on("agent_settled", update);
  for (const ev of ["session_before_switch", "session_before_fork", "session_shutdown", "session_start"]) {
    pi.on(ev, stop);
  }
  pi.events.on("herdr:blocked", event => {
    if (event?.active === true) blocked++;
    else if (event?.active === false && blocked > 0) blocked--;
    else clear = false;
  });
  pi.events.on("csr:pi_modal_state", event => {
    if (event?.active !== false) clear = false;
  });
  pi.registerCommand("csr-wake", {
    description: "Enable CSR wake for this Pi session, or use /csr-wake off to stop listening.",
    handler: async (args, ctx) => {
      if (args.trim() === "off") { await stop(); return; }
      if (args.trim() || ctx.mode !== "tui" || !ctx.hasUI || !ctx.isIdle() || ctx.hasPendingMessages() || blocked) return;
      const id = sessionOf(ctx);
      if (!/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id)) return;
      const before = generation;
      const approved = await ctx.ui.confirm("CSR Bridge", "Allow addressed Bridge questions and tasks to start a Pi turn in this session? Your configured model may incur charges.");
      if (!approved || before !== generation || sessionOf(ctx) !== id || blocked || !ctx.isIdle() || ctx.hasPendingMessages() || ctx.ui.getEditorText() !== "") return;
      await stop();
      const mine = generation, cwd = ctx.cwd;
      try {
        const transport = await createLocalTransport({directory, sessionId: id});
        if (mine !== generation || sessionOf(ctx) !== id || blocked) return;
        // Pi's TUI moves keyboard focus out of the editor for permissions, menus
        // and extension dialogs. Observe the confirmed editor, never replace it.
        let tui, editor;
        ctx.ui.setWidget("csr.wake.guard", ui => {
          tui = ui;
          editor = ui.getFocusedComponent?.();
          return {render: () => [], invalidate() {}, dispose() { tui = undefined; }};
        });
        removeGuard = () => ctx.ui.setWidget("csr.wake.guard", undefined);
        const promptClear = () => !!tui && !!editor && tui.hasOverlay?.() === false &&
          tui.getFocusedComponent?.() === editor && editor.focused === true &&
          editor.isShowingAutocomplete?.() === false && editor.getText?.() === "";
        if (!promptClear()) throw Error("cannot verify editor");
        const joined = invoke(cwd, id);
        if (joined.joined !== true || joined.sessionId !== id) throw Error("unverified");
        current = ctx; sid = id; boundCwd = cwd; clear = true;
        process.env.CSR_PI_WAKE_SESSION = id;
        const instance = createWakeReceiver({
          enabled: true, mode: "tui", sessionId: id, transport,
          authorizePendingClaim: ({sessionId, itemId, requestId}) => {
            if (mine !== generation || sessionId !== sid || sessionId !== id || requestId !== itemId) return;
            return invoke(cwd, id, itemId);
          },
          readState: () => {
            const live = current;
            if (!live || mine !== generation || live.cwd !== cwd || !live.hasUI || process.env.CSR_PI_WAKE_SESSION !== id) return {};
            return { mode: live.mode, sessionId: sessionOf(live), editorText: live.ui.getEditorText(),
              idle: live.isIdle(), pendingMessages: live.hasPendingMessages(),
              approvalState: clear && !blocked && promptClear() ? "clear" : "unknown" };
          },
          sendMessage: (message, options) => pi.sendMessage(message, options),
        });
        const result = await instance.start();
        if (!result.started || mine !== generation) { await instance.stop(); throw Error("no listener"); }
        receiver = instance;
        ctx.ui.notify("CSR wake enabled for this session", "info");
      } catch {
        if (generation === mine) await stop();
        ctx.ui.notify("CSR wake unavailable. Check the Pi-enabled engine and vendor consent.", "warning");
      }
    },
  });
}
