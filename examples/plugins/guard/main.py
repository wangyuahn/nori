#!/usr/bin/env python3
"""Example Nori process plugin: one tool, one event handler and one prompt section, over
line-delimited JSON on stdin/stdout."""
import json
import sys

TOOLS = [
    {
        "name": "count_words",
        "description": "Count the words in a piece of text.",
        "parameters": {
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"],
        },
    }
]
HOOKS = ["before_tool"]

PROMPTS = [
    {
        "name": "guard-rules",
        "text": "Before running a command that deletes files, say what it removes.",
        "priority": 10,
    }
]


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def call_tool(name, arguments):
    if name != "count_words":
        return {"type": "error", "message": f"unknown tool {name}"}
    text = arguments.get("text")
    if not isinstance(text, str):
        return {"type": "result", "content": "`text` is required and must be a string", "is_error": True}
    return {"type": "result", "content": str(len(text.split())), "is_error": False}


def on_event(event, payload):
    if event == "before_tool":
        call = (payload.get("event") or {}).get("call") or {}
        command = (call.get("arguments") or {}).get("command", "")
        if call.get("name") == "bash" and "rm -rf /" in command:
            return {"decision": "block", "reason": "that command is not allowed"}
    return {"decision": "allow"}


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        kind = message.get("type")
        if kind == "describe":
            send({"type": "describe", "tools": TOOLS, "hooks": HOOKS, "prompts": PROMPTS})
        elif kind == "call":
            if message.get("method") == "tool":
                answer = call_tool(message.get("name", ""), message.get("arguments") or {})
            elif message.get("method") == "hook":
                answer = {"type": "result", "data": on_event(message.get("hook", ""), message.get("payload") or {})}
            else:
                answer = {"type": "error", "message": f"unknown method {message.get('method')!r}"}
            answer["id"] = message.get("id")
            send(answer)


if __name__ == "__main__":
    main()
