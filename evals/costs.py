"""Offline budgets for local MCP exchanges. Never emit raw arguments or receipts."""
import json

# Review triggers, not success criteria. One complete dialogue including readback.
BUDGETS = {
    case: dict(mcp=calls, http=requests)
    for case, calls, requests in (
        ("week", 1, 3), ("move", 3, 8), ("repeats", 3, 14), ("compare", 1, 9),
        ("block", 5, 43), ("delete", 3, 5), ("sleep", 1, 4), ("threshold", 2, 4),
        ("structured", 2, 16), ("recover", 3, 6), ("threshold_review", 3, 10))
}


def over_budget(cost, limits):
    return [key for key, maximum in limits.items() if cost[key] > maximum]


def measure(exchange, count, *, http, verified, unnecessary=None):
    """Count canonical JSON via a caller-supplied tokenizer. UI judgement stays separate."""
    def encode(data):
        return json.dumps(data, ensure_ascii=False, sort_keys=True, separators=(",", ":"))

    seen = set()
    calls = schema = response = repeated = repairs = inputs = 0
    failed = False
    for phase, method, params, reply in exchange:
        if phase == "setup":
            continue
        result = reply.get("result", {})
        if method == "tools/list" and not schema:
            schema = count(encode(result["tools"]))
        if method != "tools/call":
            continue
        calls += 1
        repairs += int(failed)
        failed = bool(reply.get("error") or result.get("isError"))
        response += count(encode(reply.get("error", result)))
        args = params["arguments"]
        inputs += count(encode(args))
        duplicate = {}
        for key, value in args.items():
            field = (params["name"], key, encode(value))
            if field in seen:
                duplicate[key] = value
            seen.add(field)
        if duplicate:
            repeated += count(encode(duplicate))
    return dict(mcp=calls, http=http, schema_tokens=schema, response_tokens=response,
                input_tokens=inputs, repeated_input_tokens=repeated, recovery_calls=repairs,
                unnecessary=unnecessary, verified=verified)
