//! Fixed interpreter selection over the reusable Wasmtime host component.
use anyhow::Result;
pub const MODULE: &[u8] = include_bytes!("../crates/setun-guest/artifacts/setun_guest.wasm");
pub const DEFAULT_FUEL: u64 = 100_000_000;
pub const MAX_FUEL: u64 = 100_000_000;
pub struct ScratchVm {
    runtime: setun_wasm::Runtime,
    guest: setun_wasm::CompiledGuest,
    module_hash: String,
}
impl ScratchVm {
    pub fn new() -> Result<Self> {
        let runtime = setun_wasm::Runtime::new(setun_wasm::Limits {
            memory_bytes: 64 * 1024 * 1024,
            fuel: MAX_FUEL,
        })?;
        let guest = runtime.compile(MODULE)?;
        Ok(Self {
            runtime,
            guest,
            module_hash: crate::store::hash(MODULE),
        })
    }
    pub fn module_hash(&self) -> &str {
        &self.module_hash
    }
    pub fn eval(&self, input: &[u8], fuel: u64) -> Result<Vec<u8>> {
        Ok(self.eval_response(input, fuel)?.output_bytes)
    }
    pub fn eval_response(&self, input: &[u8], fuel: u64) -> Result<setun_wasm::JsonResponse> {
        self.runtime.invoke_bytes(&self.guest, input, fuel)
    }
}
