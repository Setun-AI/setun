#!/usr/bin/env python3
"""DETERMINISTIC TEST FIXTURE, not a language model or quality benchmark.
Selects scripted responses from request history, so each session is independent.
No credentials are required, inspected, or logged.
"""
import argparse
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def call(name, args):
    return {"role": "assistant", "content": None, "tool_calls": [
        {"id": "fixture-" + name, "type": "function", "function": {
            "name": name, "arguments": json.dumps(args)}}]}


def scripted(body):
    messages = body["messages"]
    user_index = max(i for i, m in enumerate(messages) if m["role"] == "user")
    task = messages[user_index]["content"]
    results = [json.loads(m["content"]) for m in messages[user_index + 1:] if m["role"] == "tool"]
    for m in messages:
        if m["role"] == "assistant" and isinstance(m.get("content"), str):
            try:
                data = json.loads(m["content"])
                title = data.get("untrusted_task_data", {}).get("outline", {}).get("title", "")
                if title.startswith("fixture-mem-"):
                    task = "Current memory task (data): " + title
            except (ValueError, TypeError):
                pass
    if task.startswith('{"frame_return":'):
        transition = json.loads(task)
        task = transition["resume_task"]
        results.insert(0, transition["frame_return"])
    if task == "fixture-mem-root" or task.startswith("Current memory task (data): fixture-mem-"):
        # Scripted decisions; actual guest, SQLite coordinator and wire are real.
        assert any(t["function"]["name"] == "mem" for t in body["tools"])
        label = task.removeprefix("Current memory task (data): ")
        n = len(results)
        if label == "fixture-mem-root":
            ops = [{"op":"todo","title":"fixture-mem-plan","children":["fixture-mem-first","fixture-mem-second"],"parent_id":None},{"op":"next"}]
        elif label == "fixture-mem-plan":
            assert "UNIQUE_CHILD_FINDING" not in json.dumps(messages)
            ops = [{"op":"next"},{"op":"next"},{"op":"pop","result":"plan complete","evidence":[],"unresolved":[]}]
        elif label == "fixture-mem-first":
            ops = [{"op":"think","text":"UNIQUE_CHILD_FINDING","evidence":[]},{"op":"pop","result":"first complete","evidence":[],"unresolved":[]}]
            if body["model"] == "repeat-memory-id":
                ops.insert(1, dict(ops[0]))
        else:
            if n:
                assert "UNIQUE_CHILD_FINDING" in json.dumps(results)
            ops = [{"op":"recall","query":"UNIQUE_CHILD_FINDING","cursor":None},{"op":"pop","result":"second complete retrieved old finding","evidence":[],"unresolved":[]}]
        if n < len(ops):
            msg = call("mem", {"operation":ops[n]})
            msg["tool_calls"][0]["id"] = label + "-" + str(n)
            if body["model"] == "repeat-memory-id" and label == "fixture-mem-first" and n < 2:
                msg["tool_calls"][0]["id"] = "reused-provider-id"
        else:
            msg = {"role":"assistant","content":"Scripted memory fixture complete."}
        return {"choices":[{"message":msg}]}
    if task == "malformed-response":
        return {"choices": []}
    if task == "malformed-tool":
        if not results:
            msg = call("write_file", {})
            msg["tool_calls"][0]["function"]["arguments"] = "{broken"
        else:
            assert "error" in results[-1]["result"]
            msg = {"role": "assistant", "content": "Malformed arguments rejected."}
    elif task == "shell-crash":
        if not results:
            msg = call("shell", {"command": "printf $$ > shell.pid; printf started > marker; sleep 30; printf replayed >> marker"})
        else:
            msg = {"role": "assistant", "content": "Ambiguous shell acknowledged; not repeated."}
    elif task == "fixture-wasm-work":
        # Scripted model DECISIONS only. The Rust executor and Lean checker are real.
        if not results:
            msg = call("wasm_run", {"name": "numbers", "code": "state.values = [1, 2, 3]; 0"})
        elif len(results) == 1:
            assert results[-1]["result"]["execution_handle"]
            msg = call("wasm_run", {"name": "numbers", "code": "let total = 0; for n in state.values { total += n; } total", "verify_spec": "sum_list.v1"})
        elif len(results) == 2:
            assert results[-1]["result"]["verified"] is True
            msg = call("wasm_run", {"name": "numbers", "code": "state.values.push(99); 999", "verify_spec": "sum_list.v1"})
        elif len(results) == 3:
            assert "error" in results[-1]["result"]
            msg = call("work_verify", {"execution_handle": results[1]["result"]["execution_handle"], "spec_id": "sum_list.v1"})
        else:
            assert results[-1]["result"]["verified"] is True
            msg = {"role": "assistant", "content": "Deterministic fixture decisions: real guest sum accepted by Lean; wrong guest result rejected. Exact I/O property only, not a general program proof."}
    elif task == "fixture-child":
        if not results:
            msg = call("write_file", {"path": "finding.txt", "content": "cobalt-17\n" + "archived detail " * 200})
        elif len(results) == 1:
            msg = call("read_file", {"path": "finding.txt"})
        else:
            msg = call("return_frame", {"summary": "Finding saved. Recover the archived evidence to obtain the code.",
                      "evidence": [results[-1]["evidence"]], "unresolved": ["Does the code match the source?"]})
    elif task == "fixture-root":
        if not results:
            msg = call("push_frame", {"task": "fixture-child"})
        elif len(results) == 1:
            compact = results[0].get("return", results[0])
            msg = call("inspect_evidence", {"handle": compact["frame"]})
        else:
            assert "cobalt-17" in json.dumps(results[-1])
            msg = {"role": "assistant", "content": "Recovered cobalt-17 from archived child evidence. Source comparison remains unresolved."}
    else:
        msg = {"role": "assistant", "content": "Fixture continuation completed."}
    return {"choices": [{"message": msg, "finish_reason": "tool_calls" if msg.get("tool_calls") else "stop"}]}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            size = int(self.headers["Content-Length"])
            if size > 4 * 1024 * 1024:
                raise ValueError("request too large")
            response = scripted(json.loads(self.rfile.read(size)))
            payload = json.dumps(response).encode()
            self.send_response(200)
        except Exception:
            payload = b'{"fixture_error":"invalid request or unexpected history"}'
            self.send_response(400)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--stdio", action="store_true", help="HTTP framing over pipes; no network socket")
    args = parser.parse_args()
    if args.stdio:
        first = sys.stdin.buffer.readline()
        assert first == b"POST /v1/chat/completions HTTP/1.1\r\n"
        headers = {}
        while True:
            line = sys.stdin.buffer.readline()
            if line == b"\r\n":
                break
            key, value = line.decode().split(":", 1)
            headers[key.lower()] = value.strip()
        body = sys.stdin.buffer.read(int(headers["content-length"]))
        payload = json.dumps(scripted(json.loads(body))).encode()
        sys.stdout.buffer.write(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: " + str(len(payload)).encode() + b"\r\n\r\n" + payload)
        sys.exit(0)
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"http://127.0.0.1:{server.server_port}/v1/chat/completions", flush=True)
    server.serve_forever()
