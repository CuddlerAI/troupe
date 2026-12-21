PROMPT = "Reply with exactly PROBE_OK."
REPLY = "PROBE_OK"
PROMPT_MARKERS = {"claude": ("❯",), "codex": ("›", "»"), "agy": (">",)}


def missing_fields(fake, live):
    return sorted(fake.keys() - live.keys())


def safe_text(value):
    if value.strip() in (PROMPT, REPLY, ""):
        return value.strip()
    return "redacted"


def sanitize_hook(value, fixture):
    if isinstance(value, dict):
        schema = fixture if isinstance(fixture, dict) else {}
        return {key: sanitize_hook(value[key], expected)
                for key, expected in schema.items() if key in value}
    if isinstance(value, list):
        if isinstance(fixture, list) and fixture:
            return [sanitize_hook(item, fixture[0]) for item in value]
        return []
    if isinstance(value, str):
        return fixture if value == fixture else safe_text(value)
    if isinstance(value, bool):
        return value
    if isinstance(value, (int, float)):
        return 0
    return None


def clean_message(message, cli, role):
    content = message.get("content")
    if cli == "claude" and role == "user":
        return {"content": PROMPT if isinstance(content, str) else [{"type": "text", "text": PROMPT}]}
    if isinstance(content, str):
        return {"content": safe_text(content)}
    if not isinstance(content, list):
        return {}
    types = ("input_text", "output_text") if cli == "codex" else ("text",)
    blocks = [
        {"type": block["type"], "text": block["text"]}
        for block in content if isinstance(block, dict)
        and block.get("type") in types
        and isinstance(block.get("text"), str)
    ]
    expected = PROMPT if role == "user" else REPLY
    if cli == "codex" and "".join(block["text"] for block in blocks).strip() == expected:
        return {"content": blocks}
    return {"content": [{"type": block["type"], "text": safe_text(block["text"])} for block in blocks]}


def sanitize_transcript(cli, records, dialogue_indices):
    samples = []
    for index in dialogue_indices:
        record = records[index]
        kind = record.get("type")
        if cli == "claude" and kind in ("user", "assistant"):
            msg = record.get("message")
            if isinstance(msg, dict):
                samples.append({"type": kind, "message": clean_message(msg, cli, kind)})
        if cli == "codex" and kind == "response_item":
            msg = record.get("payload")
            if isinstance(msg, dict) and msg.get("type") == "message" and msg.get("role") in ("user", "assistant"):
                samples.append({"type": kind, "payload": {"type": "message", "role": msg["role"],
                                                          **clean_message(msg, cli, msg["role"])}})
        if cli == "agy" and kind in ("USER_INPUT", "PLANNER_RESPONSE") and isinstance(record.get("content"), str):
            content = record["content"]
            _, tag, after = content.partition("<USER_REQUEST>")
            request, end, _ = after.partition("</USER_REQUEST>")
            text = ("<USER_REQUEST>\n" + safe_text(request) + "\n</USER_REQUEST>"
                    if kind == "USER_INPUT" and tag and end else safe_text(content))
            samples.append({"type": kind, "step_index": len(samples), "content": text})
    return samples


def sanitize_screen(cli, screen):
    markers = PROMPT_MARKERS[cli]
    placeholders = (
        "Ask Codex to do anything",
        "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
        "Plan mode: research & plan only (shift+tab to cycle)",
        "Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
        "Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
    )
    cleaned = []
    for line in screen.splitlines():
        text = line.strip()
        if not text or set(text) == {"─"}:
            cleaned.append(text)
        elif line.startswith(markers):
            marker, draft = line[0], line[1:].strip()
            known = draft in placeholders or (
                cli == "agy" and draft.endswith("...") and len(draft) > 3
                and any(full.startswith(draft[:-3]) for full in placeholders))
            cleaned.append(marker + (" " + (draft if known else "redacted") if draft else ""))
        elif line.startswith("? for shortcuts"):
            cleaned.append("? for shortcuts")
        else:
            cleaned.append("redacted")
    return "\n".join(cleaned)
