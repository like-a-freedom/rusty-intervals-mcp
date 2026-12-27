"""Reference client for a single athlete and serialized MCP tools/call requests.

The host owns accept/decline and the review display. Never expose them to the
model. Create a fresh instance when the client, server or athlete changes.
"""
import json
from copy import deepcopy


READS = {"analyze_training", "analyze_race", "compare_periods", "track_progress",
         "assess_recovery", "discover_raw_data", "query_raw_data"}
PREVIEWS = {"plan_training", "modify_training", "manage_profile", "annotate_activity"}


def blocked(message):
    return {"isError": True, "content": [{"type": "text", "text": message}]}


class CoachingHost:
    def __init__(self, send, show, *, athlete):
        self.athlete = athlete
        self.send = send
        self.show = show
        self.decline()

    def decline(self):
        self.pending = None
        self.accepted = False

    def accept(self, receipt):
        """The trusted UI calls this only for the card the athlete approved."""
        self.accepted = bool(self.pending and self.pending[0] == receipt)
        return self.accepted

    def call(self, name, args):
        action = args.get("action")
        if (name in READS or (name == "manage_gear" and action == "list")
                or (name == "manage_profile" and action in ("get", "coaching_context", "operation_status"))):
            return self.send(name, args)
        if name not in PREVIEWS:
            return blocked("This host permits only reviewed changes. No write sent.")
        params = dict(args)
        dry = params.pop("dry_run", False)
        receipt = params.pop("preview_id", None)
        identity = (name, json.dumps(params, sort_keys=True, allow_nan=False))
        approved = self.accepted and self.pending == (receipt, identity)
        if name == "plan_training" and action == "apply":
            approved = (self.accepted and self.pending and self.pending[0] == receipt
                        and self.pending[1][0] == name and dry is False and
                        params == {"action": "apply", "idempotency_token":
                                   json.loads(self.pending[1][1]).get("idempotency_token")})
            self.decline()
            return self.send(name, args) if approved else blocked("No matching approved plan. No write sent.")
        self.decline()
        if dry is True:
            result = self.send(name, args)
            meta = (result.get("structuredContent") or {}).get("metadata") or {}
            if (not result.get("isError") and meta.get("status") == "preview"
                    and meta.get("preview_id") and meta.get("changes")):
                self.pending = (meta["preview_id"], identity)
                self.show(dict(tool=name, athlete=self.athlete, preview_id=meta["preview_id"],
                               missing_instructions=meta.get("facts", {}).get("missing_instructions", []),
                               changes=deepcopy(meta["changes"]), warnings=meta.get("warnings", [])))
            return result
        if not approved:
            return blocked("No matching athlete approval. No write sent. Show a fresh preview and wait.")
        return self.send(name, args)
