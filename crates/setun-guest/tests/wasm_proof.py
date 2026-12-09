"""Run with Python package wasmtime (pip install wasmtime). No WASI linker."""
import json, pathlib, time
import wasmtime
path = pathlib.Path(__file__).resolve().parents[1] / 'artifacts/setun_guest.wasm'
config = wasmtime.Config()
config.consume_fuel = True
engine = wasmtime.Engine(config)
t0 = time.perf_counter()
module = wasmtime.Module.from_file(engine, str(path))
compile_ms = (time.perf_counter()-t0)*1000
assert list(module.imports) == [], list(module.imports)
store = wasmtime.Store(engine)
store.set_limits(memory_size=64*1024*1024)
store.set_fuel(2_000_000_000)
t0 = time.perf_counter()
instance = wasmtime.Instance(store, module, [])
startup_ms = (time.perf_counter()-t0)*1000
exports = instance.exports(store)
assert set(exports) == {'memory','alloc','run','__data_end','__heap_base'}
assert str(exports['alloc'].type(store).params[0]) == 'i32'
assert [str(t) for t in exports['run'].type(store).results] == ['i64']
mem, alloc, run = (exports[n] for n in ['memory','alloc','run'])
assert alloc(store, -1) == 0
assert alloc(store, 1048577) == 0
assert run(store, 7, 10) == 0
records=[]
def call(script, state):
    store.set_fuel(2_000_000_000)
    data=json.dumps(dict(script=script,state=state)).encode()
    p=alloc(store,len(data)); assert p
    mem.write(store,data,p)
    assert run(store,p+1,len(data)) == 0
    start=time.perf_counter()
    packed=run(store,p,len(data)) & ((1<<64)-1)
    elapsed=(time.perf_counter()-start)*1000
    ptr,n=packed>>32,packed&0xffffffff
    assert n and n <= 4*1024*1024
    out=json.loads(bytes(mem.read(store,ptr,ptr+n)))
    records.append(dict(script=script,output=out,eval_ms=elapsed))
    return out
machines={}
a=call('state.n = 1; print(state.n); state.n',{})
assert a['ok'] and a['result']==1 and a['stdout']=='1\n'
machines['scratch']=a['state']
b=call('state.n += 1; state.n',machines['scratch'])
assert b['ok'] and b['result']==2
machines['scratch']=b['state']
c=call('state.values = []; for n in 0..6 { if n % 2 == 0 { state.values.push(n*n); } } state.values', b['state'])
assert c['ok'] and c['result']==[0,4,16]
d=call('state.n = 999; throw "rollback";', b['state'])
assert not d['ok'] and d['state']==b['state']
e=call('state.n += 10; state.n',b['state'])
f=call('state.n += 100; state.n',b['state'])
assert e['state']['n']==12 and f['state']['n']==102 and b['state']['n']==2
g=call('state.n = 999; loop {}', b['state'])
assert not g['ok'] and g['state']==b['state']
# Non-finite output must fail before lossy serde conversion, with rollback.
for expression in ['0.0/0.0', '1.0/0.0', '-1.0/0.0']:
    for script in [
        f'state.n=2; {expression}',
        f'state.n=2; state.x={expression}; 42',
        f'state.n=2; state.x={expression}; state.x',
        'state.n=2; #{a: [#{b: ' + expression + '}] }',
        'state.n=2; state.x=[#{b: [' + expression + ']}]; 42',
    ]:
        out=call(script, {'n':1})
        assert not out['ok'] and out['state']=={'n':1}, out
        assert 'non-finite' in out['error'], out
out=call('state.x=[#{v: 1.25}]; -2.5', {'n':1})
assert out['ok'] and out['result']==-2.5 and out['state']['x']==[{'v':1.25}], out
for script in ['state.n=2; Fn("abc")','state.n=2; 0..3','state.n=2; state.x=Fn("abc"); 42']:
    out=call(script, {'n':1})
    assert not out['ok'] and out['state']=={'n':1}, out
initial={'n':1,'wide':[[0]*32 for _ in range(300)]}
out=call('42', initial)
assert not out['ok'] and out['state']==initial and '8192 nodes' in out['error'], out
out=call('state.n=2; let a=0; for i in 0..40 { a=[a]; } a', {'n':1})
assert not out['ok'] and out['state']=={'n':1} and 'nesting' in out['error'], out
# Captured state may be represented by a shared Dynamic.
out=call('state.n=2; let f=|| { state.x=0.0/0.0; }; f.call(); state.x', {'n':1})
assert not out['ok'] and out['state']=={'n':1}, out
# Host fuel is an independent hard bound, below the guest operation limit.
data=json.dumps(dict(script='loop {}',state={})).encode()
p=alloc(store,len(data)); mem.write(store,data,p)
store.set_fuel(100)
try:
    run(store,p,len(data))
    raise AssertionError('fuel did not trap')
except wasmtime.Trap as exc:
    assert 'fuel' in str(exc)
# A host memory limit smaller than initial guest memory rejects instantiation.
small = wasmtime.Store(engine); small.set_limits(memory_size=65536); small.set_fuel(1000)
try:
    wasmtime.Instance(small,module,[])
    raise AssertionError('memory bound did not reject')
except wasmtime.WasmtimeError:
    pass
print(json.dumps(dict(host_fuel_trap=True,host_memory_rejection=True,imports=[],exports=list(exports),compile_ms=compile_ms,startup_ms=startup_ms,cases=records),indent=2))
