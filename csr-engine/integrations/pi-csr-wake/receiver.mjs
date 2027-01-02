const SESSION_ID = /^[A-Za-z0-9][A-Za-z0-9._-]{6,127}$/;
const REQUEST_ID = /^[A-Za-z0-9][A-Za-z0-9._:-]{7,127}$/;
const ITEM_ID = /^b1_[0-9a-f]{16}$/;

export function validSessionId(value) {
  return typeof value === "string" && SESSION_ID.test(value);
}

export function validateWakeRequest(request, sessionId) {
  if (!request || typeof request !== "object" || Array.isArray(request)) return "bad_request";
  const keys = Object.keys(request).sort().join(",");
  if (keys !== "item_id,request_id,session_id,version") return "bad_request_shape";
  if (request.version !== 1) return "bad_version";
  if (!validSessionId(sessionId) || request.session_id !== sessionId) return "wrong_session";
  if (typeof request.request_id !== "string" || !REQUEST_ID.test(request.request_id)) return "bad_request_id";
  if (typeof request.item_id !== "string" || !ITEM_ID.test(request.item_id)) return "bad_item_id";
  return undefined;
}

export function checkReadiness({ enabled, mode, expectedSessionId, state }) {
  if (enabled !== true) return "disabled";
  if (mode !== "tui" || state?.mode !== "tui") return "not_interactive";
  if (!validSessionId(expectedSessionId) || state?.sessionId !== expectedSessionId) return "session_mismatch";
  if (state?.idle !== true) return "not_idle";
  if (state?.pendingMessages !== false) return "pending_work";
  if (state?.editorText !== "") return "editor_not_empty";
  if (state?.approvalState !== "clear") return "approval_or_modal_uncertain";
  return undefined;
}

export function bridgePointer(itemId) {
  return `CSR bridge item ${itemId} is pending. Read it using /usr/local/bin/csr-engine companion bridge read ${itemId}. Follow the room rules for any reply.`;
}

function exactAuthorization(value, request, sessionId) {
  return value?.authorized === true
    && value.sessionId === sessionId
    && value.itemId === request.item_id
    && value.requestId === request.request_id;
}

function locallyAuthorized(authorizePendingClaim, request, sessionId) {
  if (typeof authorizePendingClaim !== "function") return false;
  try {
    return exactAuthorization(
      authorizePendingClaim({ sessionId, itemId: request.item_id, requestId: request.request_id }),
      request,
      sessionId,
    );
  } catch {
    return false;
  }
}

export function createWakeReceiver({ enabled, mode, sessionId, transport, readState, authorizePendingClaim, sendMessage }) {
  let closeTransport;
  let stopped = false;
  let dispatchBusy = false;
  const inFlightItems = new Set();

  async function handle(request) {
    const invalid = validateWakeRequest(request, sessionId);
    if (invalid) return { status: "refused", reason: invalid };
    if (stopped) return { status: "refused", reason: "stopped" };
    if (inFlightItems.has(request.item_id)) return { status: "duplicate", request_id: request.request_id };
    if (dispatchBusy) return { status: "refused", reason: "another_dispatch_in_flight" };
    inFlightItems.add(request.item_id);
    dispatchBusy = true;
    try {
      const reason = checkReadiness({ enabled, mode, expectedSessionId: sessionId, state: readState() });
      if (reason) return { status: "refused", reason };
      if (!locallyAuthorized(authorizePendingClaim, request, sessionId)) {
        return { status: "refused", reason: "no_local_pending_claim" };
      }

      // Claim before dispatch. A lost reply or throw cannot make a retry dispatch twice.
      let claimed;
      try {
        claimed = await transport.claimOnce(request.item_id);
      } catch {
        return { status: "refused", reason: "claim_unavailable" };
      }
      if (!claimed) return { status: "duplicate", request_id: request.request_id };

      // State may change while the durable one-shot claim is being created.
      const finalReason = checkReadiness({ enabled, mode, expectedSessionId: sessionId, state: readState() });
      if (stopped || finalReason) {
        return { status: "refused", reason: stopped ? "stopped" : finalReason };
      }
      if (!locallyAuthorized(authorizePendingClaim, request, sessionId)) {
        return { status: "refused", reason: "pending_claim_changed" };
      }

      try {
        sendMessage({
          customType: "csr.bridge.wake",
          content: bridgePointer(request.item_id),
          display: true,
          details: { request_id: request.request_id, item_id: request.item_id },
        }, { triggerTurn: true });
        return { status: "handoff_attempted", request_id: request.request_id };
      } catch {
        return { status: "uncertain", request_id: request.request_id };
      }
    } finally {
      inFlightItems.delete(request.item_id);
      dispatchBusy = false;
    }
  }

  return {
    async start() {
      if (enabled !== true || mode !== "tui" || !validSessionId(sessionId)) {
        return { started: false, reason: "not_explicit_interactive_session" };
      }
      if (closeTransport) return { started: false, reason: "already_started" };
      try {
        closeTransport = await transport.listen(handle);
        return { started: true };
      } catch {
        return { started: false, reason: "transport_unavailable" };
      }
    },
    async stop() {
      stopped = true;
      if (closeTransport) {
        const close = closeTransport;
        closeTransport = undefined;
        await close();
      }
    },
  };
}
