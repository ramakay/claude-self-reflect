import test from "node:test";
import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { createHash } from "node:crypto";
import { mkdtemp, rm, lstat } from "node:fs/promises";
import { createConnection } from "node:net";
import { install } from "./index.ts";

const sid = "12345678-1234-4567-8123-123456789abc";
const item = "b1_aabbccdd11223344";
async function fixture(t) {
  const directory = await mkdtemp("/tmp/csr-pit-");
  const socketPath = directory + "/" + createHash("sha256").update(sid).digest("hex") + ".sock";
  const events = new EventEmitter(), handlers = {}, sent = [], notices = [];
  let command;
  const ui = {confirm: async () => true, getEditorText: () => "", notify: (msg, level) => notices.push(level)};
  const editor = {focused:true, isShowingAutocomplete:()=>false, getText:()=>""};
  const tui = {getFocusedComponent:()=>editor, hasOverlay:()=>false};
  let guard;
  ui.setWidget=(_key,create)=>{guard?.dispose();guard=create?.(tui)};
  const ctx = {cwd: directory, hasUI:true, mode:"tui", isIdle:() => true, hasPendingMessages:() => false,
    sessionManager: {getSessionId: () => sid}, ui};
  const state = {authorized:true, joins:0, checks:0, detaches:0};
  install({events, on:(key,f) => {handlers[key]=f}, sendMessage:(...args)=>sent.push(args),
    registerCommand:(name,opts)=>{assert.equal(name,"csr-wake");command=opts.handler}},
    (cwd,sessionId,itemId,detach) => {
      assert.equal(cwd,directory); assert.equal(sessionId,sid);
      if (detach) {state.detaches++;return {detached:true,sessionId}}
      if (!itemId) {state.joins++;return {joined:true,sessionId}}
      state.checks++;
      return {authorized:state.authorized,sessionId,itemId,requestId:itemId};
    },directory);
  t.after(async () => {await handlers.session_shutdown();await rm(directory,{recursive:true,force:true})});
  const send = (itemId = item) => new Promise((resolve,reject) => {
    const conn = createConnection(socketPath); let text = "";
    conn.setTimeout(4000,()=>conn.destroy(Error("timeout")));
    conn.setEncoding("utf8");
    conn.on("connect", () => conn.write(JSON.stringify({version:1,session_id:sid,request_id:itemId,item_id:itemId}) + "\n"));
    conn.on("data",buf=>text+=buf);
    conn.on("end",()=>{try{resolve(JSON.parse(text))}catch(e){reject(e)}});
    conn.on("error",reject);
  });
  return {cmd: (args="") => command(args,ctx), socketPath, ctx, ui, state, sent, events, handlers, send, notices, tui, editor};
}

test("Pi refuses RPC, denied enrollment and a switch while the confirmation is open", async t => {
  const f=await fixture(t);
  f.ctx.mode="rpc"; await f.cmd();
  f.ctx.mode="tui"; f.ui.confirm=async()=>false; await f.cmd();
  f.ui.confirm=async()=>{await f.handlers.session_before_switch();return true};await f.cmd();
  assert.equal(f.state.joins,0);
  await assert.rejects(lstat(f.socketPath),{code:"ENOENT"});
});

test("one addressed native turn over a real local socket with no Herdr dependency", async t => {
  const f=await fixture(t);
  await f.cmd();
  assert.deepEqual(f.notices,["info"]);
  assert.equal((await f.send()).status,"handoff_attempted");
  assert.equal(f.state.checks,2);
  assert.equal((await f.send()).status,"duplicate");
  assert.equal(f.sent.length,1);
  assert.deepEqual(f.sent[0][1],{triggerTurn:true});
  assert.equal(f.sent[0][0].details.item_id,item);
  assert.equal(process.env.CSR_PI_WAKE_SESSION,sid);
  await f.cmd("off");
  assert.equal(f.state.detaches,1);
  assert.equal(process.env.CSR_PI_WAKE_SESSION,undefined);
  await assert.rejects(lstat(f.socketPath),{code:"ENOENT"});
});

test("draft, busy, blocked host, queue, revoked consent and switched session all refuse", async t => {
  const f=await fixture(t);await f.cmd();
  f.ui.getEditorText=()=>" ";assert.equal((await f.send()).reason,"editor_not_empty");
  f.ui.getEditorText=()=>"";
  f.ctx.isIdle=()=>false;assert.equal((await f.send()).reason,"not_idle");f.ctx.isIdle=()=>true;
  f.events.emit("herdr:blocked",{active:true});
  assert.equal((await f.send()).reason,"approval_or_modal_uncertain");
  f.events.emit("herdr:blocked",{active:false});
  f.ctx.hasPendingMessages=()=>true;assert.equal((await f.send()).reason,"pending_work");
  f.ctx.hasPendingMessages=()=>false;f.state.authorized=false;
  assert.equal((await f.send()).reason,"no_local_pending_claim");
  f.state.authorized=true;f.ctx.sessionManager.getSessionId=()=>"another";
  assert.equal((await f.send()).reason,"session_mismatch");
  await f.handlers.session_before_fork();
  assert.equal(f.sent.length,0);
  await assert.rejects(lstat(f.socketPath),{code:"ENOENT"});
});


test("Pi in a plain terminal refuses dialogs, overlays, autocomplete and loss of the UI guard", async t => {
  const f=await fixture(t);await f.cmd();
  f.tui.hasOverlay=()=>true;assert.equal((await f.send()).reason,"approval_or_modal_uncertain");
  f.tui.hasOverlay=()=>false;f.tui.getFocusedComponent=()=>({focused:true});
  assert.equal((await f.send()).reason,"approval_or_modal_uncertain");
  f.tui.getFocusedComponent=()=>f.editor;f.editor.isShowingAutocomplete=()=>true;
  assert.equal((await f.send()).reason,"approval_or_modal_uncertain");
  f.editor.isShowingAutocomplete=()=>false;f.ui.setWidget("csr.wake.guard",undefined);
  assert.equal((await f.send()).reason,"approval_or_modal_uncertain");
  assert.equal(f.sent.length,0);
});

test("unverifiable focus never enrolls a Pi session", async t => {
  const f=await fixture(t);f.tui.getFocusedComponent=undefined;await f.cmd();
  assert.equal(f.state.joins,0);
  assert.deepEqual(f.notices,["warning"]);
  await assert.rejects(lstat(f.socketPath),{code:"ENOENT"});
});
