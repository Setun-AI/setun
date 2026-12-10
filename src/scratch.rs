//! Named durable scratch orchestration; computation is inside the guest, proof in Lean.
use crate::{
    execution,
    runtime::Runtime,
    scratch_vm::{DEFAULT_FUEL, MAX_FUEL, MODULE, ScratchVm},
    store::{hash, machine_name},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunArgs {
    pub code: String,
    pub name: Option<String>,
    pub fuel: Option<u64>,
    pub verify_spec: Option<String>,
    #[serde(default)]
    pub reset: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkArgs {
    pub name: String,
    pub to: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifyArgs {
    pub execution_handle: String,
    pub spec_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyArgs {}
impl Runtime {
    fn scratch_vm(&self) -> Result<&ScratchVm> {
        if self.scratch.get().is_none() {
            let vm = ScratchVm::new()?;
            self.store.artifact(MODULE)?;
            self.scratch
                .set(vm)
                .map_err(|_| anyhow::anyhow!("scratch initialization conflict"))?;
        }
        self.scratch.get().context("scratch unavailable")
    }
    pub fn set_lean_bin(&mut self, path: std::path::PathBuf) {
        self.lean_bin = Some(path);
        self.prover.take();
    }
    pub(crate) fn verify_receipt(
        &self,
        receipt: &Value,
        handle: &str,
        spec: &str,
    ) -> Result<Value> {
        ensure!(spec == "sum_list.v1", "unsupported specification");
        execution::validate_receipt(receipt)?;
        ensure!(
            execution::payload_hash(receipt)? == handle,
            "execution handle mismatch"
        );
        let field = |key: &str| {
            receipt[key]
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("missing receipt field {key}"))
        };
        self.store.read_artifact(&field("module_hash")?)?;
        let raw = self.store.read_artifact(&field("raw_output_hash")?)?;
        ensure!(
            serde_json::from_slice::<Value>(&raw)? == receipt["output"],
            "actual output binding mismatch"
        );
        let (values, result) = execution::sum_io(receipt)?;
        let claim = setun_gate::WorkClaim {
            schema: "setun.work.v1".into(),
            spec: spec.into(),
            module_hash: field("module_hash")?,
            input_hash: field("input_hash")?,
            prestate_hash: field("prestate_hash")?,
            output_hash: field("output_hash")?,
            poststate_hash: field("poststate_hash")?,
            values,
            result,
        };
        let accepted = if let Some(path) = &self.lean_bin {
            if self.prover.get().is_none() {
                let digest = hash(&std::fs::read(path).context("Lean checker unavailable")?);
                let verifier =
                    setun_gate::WorkVerifier::new(path, &digest).map_err(anyhow::Error::msg)?;
                self.prover
                    .set(verifier)
                    .map_err(|_| anyhow::anyhow!("prover initialization conflict"))?;
            }
            self.prover
                .get()
                .context("prover unavailable")?
                .verify_work(&claim)
        } else {
            setun_gate::verify_work(&claim)
        }
        .map_err(anyhow::Error::msg)?;
        ensure!(accepted.matches(&claim), "verification capability mismatch");
        Ok(
            json!({"kind":"setun.verification.v1","execution_handle":handle,"spec_id":spec,"verified":true,"certificate":accepted.to_json(),"scope":"exact pre-execution values sum equals actual guest result; not arbitrary program semantics"}),
        )
    }
    pub fn work_verify(&self, session: Option<&str>, args: VerifyArgs) -> Result<Value> {
        let receipt = self.store.execution(&args.execution_handle)?;
        if let Some(session) = session {
            ensure!(
                receipt["session"] == session
                    || self
                        .store
                        .machines(session)?
                        .iter()
                        .any(|m| m["execution_handle"] == args.execution_handle),
                "execution is not in this session"
            );
        }
        let certificate = self.verify_receipt(&receipt, &args.execution_handle, &args.spec_id)?;
        let verification_handle = self.store.artifact(&serde_json::to_vec(&certificate)?)?;
        Ok(
            json!({"execution_handle":args.execution_handle,"spec_id":args.spec_id,"verification_handle":verification_handle,"verified":true}),
        )
    }
    pub fn wasm_run(&self, session: &str, frame: &str, args: RunArgs) -> Result<Value> {
        let name = args.name.as_deref().unwrap_or("scratch");
        machine_name(name)?;
        let fuel = args.fuel.unwrap_or(DEFAULT_FUEL);
        ensure!(
            (1..=MAX_FUEL).contains(&fuel),
            "fuel must be 1..={MAX_FUEL}"
        );
        if let Some(spec) = &args.verify_spec {
            ensure!(spec == "sum_list.v1", "unsupported specification");
        }
        let machine = self.store.machine(session, name)?;
        ensure!(
            machine.is_some() || self.store.machines(session)?.len() < 128,
            "machine limit reached"
        );
        let prestate = if args.reset {
            json!({})
        } else {
            machine
                .as_ref()
                .map(|m| m["state"].clone())
                .unwrap_or_else(|| json!({}))
        };
        let input = execution::checked_input(&args.code, &prestate)?;
        let input_bytes = serde_json::to_vec(&input)?;
        let vm = self.scratch_vm()?;
        let response = vm.eval_response(&input_bytes, fuel)?;
        let output = response.output;
        execution::checked_output(&output)?;
        let mut receipt =
            execution::make_receipt(session, frame, name, vm.module_hash(), &input, &output)?;
        receipt["raw_output_hash"] = json!(self.store.artifact(&response.output_bytes)?);
        receipt["fuel_limit"] = json!(fuel);
        receipt["host_receipt"] = serde_json::to_value(&response.receipt)?;
        receipt["previous_execution"] = machine
            .as_ref()
            .map(|m| m["execution_handle"].clone())
            .unwrap_or(Value::Null);
        receipt["reset"] = json!(args.reset);
        ensure!(
            receipt["input_hash"] == hash(&input_bytes)
                && response.receipt.input_hash == hash(&input_bytes)
                && response.receipt.module_hash == vm.module_hash()
                && response.receipt.output_hash == hash(&response.output_bytes),
            "host receipt binding mismatch"
        );
        let expected_handle = execution::payload_hash(&receipt)?;
        // Lean runs BEFORE any machine version or trusted execution registry mutation.
        let verification = if let Some(spec) = &args.verify_spec {
            let certificate = self.verify_receipt(&receipt, &expected_handle, spec)?;
            Some(self.store.artifact(&serde_json::to_vec(&certificate)?)?)
        } else {
            None
        };
        let handle = self
            .store
            .commit_machine(session, frame, name, &output["state"], &receipt)?;
        ensure!(
            handle == expected_handle,
            "committed execution identity mismatch"
        );
        let mut preview = execution::model_preview(&receipt, &handle)?;
        if let Some(verification) = verification {
            preview["verified"] = json!(true);
            preview["verification_handle"] = json!(verification);
            preview["spec_id"] = json!(args.verify_spec);
        }
        Ok(preview)
    }
    pub fn wasm_list(&self, session: &str) -> Result<Value> {
        let mut machines = self.store.machines(session)?;
        for machine in &mut machines {
            machine
                .as_object_mut()
                .context("invalid machine metadata")?
                .remove("state");
        }
        Ok(json!({"machines":machines}))
    }
    pub fn wasm_fork(&self, session: &str, frame: &str, args: ForkArgs) -> Result<Value> {
        ensure!(
            self.store.machines(session)?.len() < 128,
            "machine limit reached"
        );
        let mut fork = self
            .store
            .fork_machine(session, frame, &args.name, &args.to)?;
        fork.as_object_mut()
            .context("invalid fork metadata")?
            .remove("state");
        Ok(fork)
    }
}
