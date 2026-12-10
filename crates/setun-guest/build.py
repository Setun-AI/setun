#!/usr/bin/env python3
"""Build guest with locked dependencies; copy the distributable artifact."""
import os, pathlib, shutil, subprocess, hashlib
root = pathlib.Path(__file__).resolve().parent
# Caller can redirect build caches; never put native build files in the crate.
target = pathlib.Path(os.environ.get('CARGO_TARGET_DIR', str(root / 'target'))).resolve()
# Keep the builder's home and checkout paths out of the artifact's panic messages.
cargo_home = pathlib.Path(os.environ.get('CARGO_HOME', str(pathlib.Path.home() / '.cargo'))).resolve()
remap = f'--remap-path-prefix={cargo_home}=/cargo --remap-path-prefix={root.parent}=/crates'
env = dict(os.environ, CARGO_TARGET_DIR=str(target), RUSTFLAGS=(os.environ.get('RUSTFLAGS', '') + ' ' + remap).strip())
subprocess.run(['cargo','build','--manifest-path',str(root/'Cargo.toml'),'--target','wasm32-unknown-unknown','--release','--locked'],env=env,check=True)
out = root/'artifacts/setun_guest.wasm'
out.parent.mkdir(exist_ok=True)
shutil.copy2(target/'wasm32-unknown-unknown/release/setun_guest.wasm',out)
print(f'{hashlib.sha256(out.read_bytes()).hexdigest()}  {out} ({out.stat().st_size} bytes)')
