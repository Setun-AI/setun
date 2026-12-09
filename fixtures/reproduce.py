#!/usr/bin/env python3
"""Run the built CLI end-to-end using the deterministic pipe HTTP fixture.
All outputs are fixture evidence, never real-model benchmark measurements.
"""
import hashlib
import json
from pathlib import Path
import subprocess
import uuid

root = Path(__file__).resolve().parent.parent
out = root / "results"
out.mkdir(exist_ok=True)
work = root / "target" / "reproduce" / uuid.uuid4().hex
work.mkdir(parents=True)
binary = root / "target" / "debug" / "setun"


def run(name, command, workspace=work):
    args = [str(binary), command[0], "--workspace", str(workspace), *command[1:]]
    completed = subprocess.run(args, capture_output=True, text=True, check=True)
    (out / f"{name}.jsonl").write_text(completed.stdout)
    assert "Bearer" not in completed.stdout
    return [json.loads(line) for line in completed.stdout.splitlines()]


common = ["--endpoint", "fixture://scripted", "--model", "deterministic-fixture", "--tokens", "1000000"]
events = run("run", ["run", "--task", "fixture-root", *common])
session = events[0]["session"]
assert events[-1]["data"]["reason"] == "completed"
assert (work / "finding.txt").read_text().startswith("cobalt-17")
returned = next(e for e in events if e["kind"] == "frame_returned")
run("child", ["inspect", "--session", session, "--frame", returned["data"]["frame"]])
projection = next(e["data"]["prompt_sha256"] for e in events if e["kind"] == "provider_request")
artifact = run("projection", ["inspect", "--artifact", projection])[0]
assert hashlib.sha256(artifact["content"].encode()).hexdigest() == projection
run("doctor", ["doctor"])
run("resume", ["resume", "--session", session, "--instruction", "Continue from saved evidence."])
fork = run("fork", ["resume", "--session", session, "--fork", str(events[0]["seq"]), "--instruction", "New fixture branch."])
assert fork[0]["session"] != session
report = run("benchmark", ["benchmark", "--task", "fixture-root", "--label", "DETERMINISTIC-PIPE-HTTP-FIXTURE", *common])[0]
assert all(r["status"] == "completed" for r in report["reports"])
summary = {
    "provider": "deterministic scripted fixture, HTTP framing over pipes",
    "tcp_tls_exercised": False,
    "real_model_exercised": False,
    "assertions": ["CLI run completed", "file written and read", "archived child recovered", "exact prompt SHA256 verified", "doctor passed", "continuation completed", "checkpoint fork completed", "both benchmark policies completed"],
    "benchmark": [{k: r[k] for k in ["policy", "status", "usage", "prompt_bytes"]} for r in report["reports"]],
    "quality_or_performance_claim": None,
}
(out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
print(json.dumps(summary, indent=2))
