#!/usr/bin/env python3
"""Real CLI/Wasmtime/Rhai/Lean acceptance; no model decisions are involved."""
import argparse
import json
import pathlib
import subprocess
import tempfile
import sqlite3
from typing import Any

p = argparse.ArgumentParser(description=__doc__)
p.add_argument("--binary", required=True)
p.add_argument("--workspace", required=True)
p.add_argument("--output", required=True)
a = p.parse_args()
base = pathlib.Path(a.workspace)
base.mkdir(parents=True, exist_ok=True)
root = pathlib.Path(tempfile.mkdtemp(prefix="run-", dir=base))
records = []

def call(command, *args, ok=True) -> Any:
    argv = [a.binary, command, "--workspace", str(root), *args]
    result = subprocess.run(argv, capture_output=True, text=True, timeout=180)
    record = dict(command=argv, exit_code=result.returncode,
                  stdout=result.stdout, stderr=result.stderr)
    records.append(record)
    pathlib.Path(a.output).write_text(json.dumps(dict(cases=records), indent=2))
    assert (result.returncode == 0) == ok, record
    return json.loads(result.stdout) if ok else result.stderr

def run(code, *args, name="numbers", ok=True):
    return call("wasm-run", "--name", name, "--code", code, *args, ok=ok)

def head(name="numbers"):
    return next(m for m in call("wasm-list")["machines"] if m["name"] == name)

init = run("state.values = [1, 2, 3]; 0")
assert init["verified"] is False
sum_code = "let total = 0; for n in state.values { total += n; } state.last_sum = total; total"
good = run(sum_code, "--verify-spec", "sum_list.v1")
assert good["result"] == 6 and good["verified"] is True
before = head()
certificate = call("inspect", "--artifact", good["verification_handle"])
certificate = json.loads(certificate["content"])
assert certificate["execution_handle"] == good["execution_handle"]
assert certificate["spec_id"] == "sum_list.v1"
assert certificate["certificate"]["claim"]["values"] == [1, 2, 3]
assert certificate["certificate"]["claim"]["result"] == 6
assert certificate["certificate"]["axioms"] == []

error = run("state.last_sum = 999; 7", "--verify-spec", "sum_list.v1", ok=False)
assert "Lean rejected" in error
assert head() == before, "false proof mutated machine"
run("state.last_sum = 999; throw \"rollback\";", ok=False)
assert head() == before, "guest error mutated machine"
run("state.last_sum = 999; loop {}", "--fuel", "1", ok=False)
assert head() == before, "fuel trap mutated machine"
run(sum_code, "--verify-spec", "unsupported.v1", ok=False)
assert head() == before
run(sum_code, "--verify-spec", "sum_list.v1", "--lean-bin", "/nonexistent/setun-lean", ok=False)
assert head() == before, "missing checker mutated machine"

archived = call("work-verify", "--execution-handle", good["execution_handle"], "--spec-id", "sum_list.v1")
assert archived["verified"] is True
wrong = run("7")
error = call("work-verify", "--execution-handle", wrong["execution_handle"], "--spec-id", "sum_list.v1", ok=False)
assert "Lean rejected" in error, "actual wrong guest output was not rejected"

call("wasm-fork", "--name", "numbers", "--to", "branch")
run("state.values.push(4); 0", name="branch")
branch = run(sum_code, "--verify-spec", "sum_list.v1", name="branch")
assert branch["result"] == 10 and branch["verified"] is True
original = run(sum_code, "--verify-spec", "sum_list.v1")
assert original["result"] == 6
assert call("doctor")["sqlite"] == "ok"
# Boundary fixture only: 128 snapshot heads reuse actual accepted state/execution.
# These are not represented as 128 guest executions or model decisions.
with sqlite3.connect(root / ".setun/store.sqlite") as db:
    seed = db.execute("SELECT state_hash,execution FROM machine_versions WHERE session='cli' AND name='numbers' ORDER BY seq DESC LIMIT 1").fetchone()
    assert seed
    db.executemany("INSERT INTO machine_versions(session,frame,name,state_hash,execution) VALUES(?,?,?,?,?)",
                   [("cap-fixture", "cli", f"cap{i}", seed[0], seed[1]) for i in range(128)])
error = call("wasm-fork", "--session", "cap-fixture", "--name", "cap0", "--to", "overflow", ok=False)
assert "machine limit reached" in error
with sqlite3.connect(root / ".setun/store.sqlite") as db:
    count = db.execute("SELECT count(DISTINCT name) FROM machine_versions WHERE session='cap-fixture'").fetchone()[0]
assert count == 128, "CLI fork bypassed runtime machine cap"
report = dict(cap_boundary_fixture="128 heads referencing real accepted state, not 128 executions",passed=True, transport="real CLI subprocess per call (restart persistence)",
              guest="real Rhai inside WebAssembly", checker="real Lean kernel, trust level zero",
              model="none; deterministic acceptance decisions only", cases=records)
pathlib.Path(a.output).write_text(json.dumps(report, indent=2))
print(json.dumps(dict(passed=True, calls=len(records), output=a.output)))
