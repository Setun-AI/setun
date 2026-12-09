"""Exercise strict next parsing in the real guest after baseline acceptance."""
import pathlib
import runpy

baseline = runpy.run_path(str(pathlib.Path(__file__).with_name('wasm_mem.py')))
call, req = baseline['call'], baseline['req']
root = dict(baseline['tasks']['p1'], status='open', owner=None)
tasks = [root]
for field in ['task_id', 'owner', 'session', 'forged']:
    response = call(req(dict(op='next', **{field: 'spoofed'}), tasks, version=5))
    assert response['ok'] is False, (field, response)
    assert 'mem' not in response, (field, response)
    assert 'unknown field' in response['error'], (field, response)
print('strict_next: 4 compiled-WASM rejections passed; no write sets')
