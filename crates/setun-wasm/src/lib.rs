//! Isolated Wasmtime scratch frames. See the repository's wasm-frames documentation.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Hash bytes using SHA-256, lowercase hex.
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// Validated compiled module; safe to reuse across fresh isolated calls.
#[derive(Clone)]
pub struct CompiledGuest {
    module: Module,
    hash: String,
}
/// Exact execution evidence bindings; not a correctness proof.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub abi: String,
    pub module_hash: String,
    pub input_hash: String,
    pub prestate_hash: String,
    pub output_hash: String,
    pub poststate_hash: String,
    pub fuel_consumed: u64,
}
/// JSON interpreter output plus byte-exact evidence.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JsonResponse {
    pub output: serde_json::Value,
    pub output_bytes: Vec<u8>,
    pub receipt: Receipt,
}

use wasmtime::{Config, Engine, Instance, Module, Store, StoreLimits, StoreLimitsBuilder};

/// Host policy (not guest-controlled).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limits {
    /// Maximum linear memory bytes.
    pub memory_bytes: usize,
    /// Instructions available per execution.
    pub fuel: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_bytes: 64 * 1024 * 1024,
            fuel: 100_000_000,
        }
    }
}
/// An integer-ABI invocation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub module: Vec<u8>,
    pub argument: i32,
}
impl Request {
    /// Invoke `step(argument)` in the supplied WAT or Wasm.
    pub fn new(module: Vec<u8>, argument: i32) -> Self {
        Self { module, argument }
    }
}
/// Immutable host-owned snapshot; cloning shares bytes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrameSnapshot {
    module: Arc<Vec<u8>>,
    memory: Arc<Vec<u8>>,
}
impl FrameSnapshot {
    /// Read-only linear memory.
    pub fn memory(&self) -> &[u8] {
        &self.memory
    }
}
/// Successful execution and persistent state.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub result: i32,
    pub snapshot: FrameSnapshot,
}
/// Reusable engine; each call owns an isolated store/instance.
pub struct Runtime {
    engine: Engine,
    limits: Limits,
    cache: Mutex<HashMap<String, CompiledGuest>>,
}
impl Runtime {
    /// Construct an instruction-metered runtime.
    pub fn new(limits: Limits) -> Result<Self> {
        ensure!(
            limits.memory_bytes <= 256 * 1024 * 1024,
            "memory policy exceeds hard cap"
        );
        let mut config = Config::new();
        config.consume_fuel(true);
        Ok(Self {
            engine: Engine::new(&config)?,
            limits,
            cache: Mutex::new(HashMap::new()),
        })
    }
    /// Compile or retrieve one of eight cached modules. Raw input cap: 8 MiB.
    /// Cache keys bind exact source bytes, not native serialized code.
    pub fn compile(&self, bytes: &[u8]) -> Result<CompiledGuest> {
        ensure!(bytes.len() <= 8 * 1024 * 1024, "module too large");
        let key = hash(bytes);
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("cache poisoned"))?;
        if let Some(guest) = cache.get(&key) {
            return Ok(guest.clone());
        }
        let module = Module::new(&self.engine, bytes)?;
        ensure!(module.imports().len() == 0, "imports forbidden");
        let guest = CompiledGuest {
            module,
            hash: key.clone(),
        };
        if cache.len() >= 8 {
            cache.clear();
        }
        cache.insert(key, guest.clone());
        Ok(guest)
    }
    /// Invoke the JSON scratch ABI using the configured fuel ceiling.
    pub fn invoke_json(
        &self,
        guest: &CompiledGuest,
        input: &serde_json::Value,
    ) -> Result<JsonResponse> {
        self.invoke_bytes(guest, &serde_json::to_vec(input)?, self.limits.fuel)
    }
    /// Cached compile + invoke convenience API. Requested fuel cannot exceed host policy.
    pub fn run_json(&self, module: &[u8], input: &[u8], fuel: u64) -> Result<JsonResponse> {
        self.invoke_bytes(&self.compile(module)?, input, fuel)
    }
    /// Fresh store and instance on every invocation. No interpreter heap state is reused.
    pub fn invoke_bytes(
        &self,
        guest: &CompiledGuest,
        input: &[u8],
        fuel: u64,
    ) -> Result<JsonResponse> {
        ensure!(
            fuel > 0 && fuel <= self.limits.fuel,
            "fuel exceeds host policy"
        );
        ensure!(input.len() <= 1024 * 1024, "input too large");
        let parsed: serde_json::Value = serde_json::from_slice(input)?;
        let policy = StoreLimitsBuilder::new()
            .memory_size(self.limits.memory_bytes)
            .instances(1)
            .memories(1)
            .tables(1)
            .table_elements(65536)
            .build();
        let mut store = Store::new(&self.engine, policy);
        store.limiter(|p| p);
        store.set_fuel(fuel)?;
        let instance = Instance::new(&mut store, &guest.module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| anyhow::anyhow!("missing memory"))?;
        let ptr = instance
            .get_typed_func::<i32, i32>(&mut store, "alloc")?
            .call(&mut store, input.len() as i32)? as u32 as usize;
        memory.write(&mut store, ptr, input)?;
        let packed = instance
            .get_typed_func::<(i32, i32), i64>(&mut store, "run")?
            .call(&mut store, (ptr as i32, input.len() as i32))? as u64;
        let len = (packed & 0xffff_ffff) as usize;
        let ptr = (packed >> 32) as usize;
        ensure!(len <= 4 * 1024 * 1024, "output too large");
        let end = ptr
            .checked_add(len)
            .ok_or_else(|| anyhow::anyhow!("output overflow"))?;
        let output_bytes = memory
            .data(&store)
            .get(ptr..end)
            .ok_or_else(|| anyhow::anyhow!("output out of bounds"))?
            .to_vec();
        let output: serde_json::Value = serde_json::from_slice(&output_bytes)?;
        let receipt = Receipt {
            abi: "setun-json-v1".into(),
            module_hash: guest.hash.clone(),
            input_hash: hash(input),
            prestate_hash: hash(&serde_json::to_vec(&parsed["state"])?),
            output_hash: hash(&output_bytes),
            poststate_hash: hash(&serde_json::to_vec(&output["state"])?),
            fuel_consumed: fuel - store.get_fuel()?,
        };
        Ok(JsonResponse {
            output,
            output_bytes,
            receipt,
        })
    }
    /// Execute untrusted Wasm, with no imports or ambient host capabilities.
    pub fn execute(&self, request: Request) -> Result<Response> {
        let module = self.compile(&request.module)?.module;
        let policy = StoreLimitsBuilder::new()
            .memory_size(self.limits.memory_bytes)
            .instances(1)
            .memories(1)
            .tables(0)
            .build();
        let mut store: Store<StoreLimits> = Store::new(&self.engine, policy);
        store.limiter(|p| p);
        store.set_fuel(self.limits.fuel)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| anyhow::anyhow!("missing memory"))?;
        let result = instance
            .get_typed_func::<i32, i32>(&mut store, "step")?
            .call(&mut store, request.argument)?;
        Ok(Response {
            result,
            snapshot: FrameSnapshot {
                module: Arc::new(request.module),
                memory: Arc::new(memory.data(&store).to_vec()),
            },
        })
    }
}
