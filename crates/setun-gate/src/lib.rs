use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkClaim {
    pub schema: String,
    pub spec: String,
    pub module_hash: String,
    pub input_hash: String,
    pub prestate_hash: String,
    pub output_hash: String,
    pub poststate_hash: String,
    pub values: Vec<u64>,
    pub result: u64,
}
const TEMPLATE: &str = include_str!("../lean/SumList.lean.in");
// Rendering replaces three occurrences of a 64-byte digest, at most 128
// seven-digit numbers plus separators, and a nine-digit result. Bound before rendering.
const _: () = assert!(TEMPLATE.len() + 192 + 128 * 8 + 9 <= 8192);
/// The Lean binary: `SETUN_LEAN_BIN`, or the elan toolchain in the home directory.
fn checker() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("SETUN_LEAN_BIN") {
        return path.into();
    }
    let home = std::env::var_os("HOME").unwrap_or_default();
    std::path::Path::new(&home).join(".elan/toolchains/leanprover--lean4---v4.34.1/bin/lean")
}
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
/// An in-process capability, deliberately neither Deserialize nor publicly constructible.
/// ```compile_fail
/// let forged = setun_gate::VerifiedWork { audit: serde_json::json!({"verified": true}) };
/// ```
#[derive(Debug)]
pub struct VerifiedWork {
    audit: serde_json::Value,
}
impl VerifiedWork {
    pub fn to_json(&self) -> serde_json::Value {
        self.audit.clone()
    }
    pub fn matches(&self, claim: &WorkClaim) -> bool {
        self.audit["claim_hash"] == sha256(&serde_json::to_vec(claim).unwrap())
    }
}
/// Trusted startup configuration; never deserialize this from model/tool arguments.
pub struct WorkVerifier {
    checker: std::path::PathBuf,
    expected_hash: String,
}
impl WorkVerifier {
    pub fn new(
        checker: impl AsRef<std::path::Path>,
        expected_sha256: &str,
    ) -> Result<Self, String> {
        let checker = checker.as_ref().canonicalize().map_err(|e| e.to_string())?;
        if sha256(&fs::read(&checker).map_err(|e| e.to_string())?) != expected_sha256 {
            return Err("checker digest mismatch".into());
        }
        Ok(Self {
            checker,
            expected_hash: expected_sha256.into(),
        })
    }
    pub fn verify_work(&self, claim: &WorkClaim) -> Result<VerifiedWork, String> {
        if sha256(&fs::read(&self.checker).map_err(|e| e.to_string())?) != self.expected_hash {
            return Err("checker digest mismatch".into());
        }
        verify_with_checker(claim, &self.checker)
    }
}
pub fn verify_work(claim: &WorkClaim) -> Result<VerifiedWork, String> {
    verify_with_checker(claim, &checker())
}
fn verify_with_checker(
    claim: &WorkClaim,
    checker: &std::path::Path,
) -> Result<VerifiedWork, String> {
    if claim.spec != "sum_list.v1" {
        return Err("unsupported specification".into());
    }
    if claim.schema != "setun.work.v1" {
        return Err("unsupported schema".into());
    }
    for hash in [
        &claim.module_hash,
        &claim.input_hash,
        &claim.prestate_hash,
        &claim.output_hash,
        &claim.poststate_hash,
    ] {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid SHA-256 digest".into());
        }
    }
    if claim.values.len() > 128
        || claim.values.iter().any(|n| *n > 1_000_000)
        || claim.result > 128_000_000
    {
        return Err("work exceeds numeric bounds".into());
    }
    let digest = sha256(&serde_json::to_vec(claim).map_err(|e| e.to_string())?);
    let values = format!(
        "[{}]",
        claim
            .values
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    );
    let source = TEMPLATE
        .replace("@VALUES@", &values)
        .replace("@RESULT@", &claim.result.to_string())
        .replace("@DIGEST@", &digest);
    let checker_hash = sha256(&fs::read(checker).map_err(|e| format!("checker unavailable: {e}"))?);
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let file = dir.path().join("Work.lean");
    fs::write(&file, &source).map_err(|e| e.to_string())?;
    let _guard = PROVER_LOCK.lock().map_err(|_| "prover lock poisoned")?;
    let version = run_checker(checker, &[std::ffi::OsStr::new("--version")], dir.path())?;
    if !version.starts_with("Lean (version 4.34.1,") {
        return Err("unsupported checker version".into());
    }
    let stdout = run_checker(
        checker,
        &[
            std::ffi::OsStr::new("-t0"),
            std::ffi::OsStr::new("-M1024"),
            std::ffi::OsStr::new("-T2000000"),
            std::ffi::OsStr::new("-j1"),
            file.as_os_str(),
        ],
        dir.path(),
    )?;
    if stdout.trim() != "'verifiedWork' does not depend on any axioms" {
        return Err(format!("axiom audit failed: {stdout}"));
    }
    if checker_hash != sha256(&fs::read(checker).map_err(|e| e.to_string())?) {
        return Err("checker changed".into());
    }
    Ok(VerifiedWork {
        audit: serde_json::json!({"claim":claim,"claim_hash":digest,"checker_hash":checker_hash,"template_hash":sha256(TEMPLATE.as_bytes()),"proof_hash":sha256(source.as_bytes()),"axioms":[],"checker_version":version.trim(),"verified":true}),
    })
}
static PROVER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn run_checker(
    checker: &std::path::Path,
    args: &[&std::ffi::OsStr],
    dir: &std::path::Path,
) -> Result<String, String> {
    let out = fs::File::create(dir.join("stdout")).map_err(|e| e.to_string())?;
    let err = fs::File::create(dir.join("stderr")).map_err(|e| e.to_string())?;
    let mut command = Command::new(checker);
    command
        .env_clear()
        .env("HOME", dir)
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    unsafe {
        command.pre_exec(|| {
            for (resource, max) in [(libc::RLIMIT_CPU, 10), (libc::RLIMIT_FSIZE, 65536)] {
                let limit = libc::rlimit {
                    rlim_cur: max,
                    rlim_max: max,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("checker timeout".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = fs::read_to_string(dir.join("stdout")).map_err(|e| e.to_string())?;
    let stderr = fs::read_to_string(dir.join("stderr")).map_err(|e| e.to_string())?;
    if !status.success() || !stderr.is_empty() {
        return Err(format!("Lean rejected: {status}: {stdout} {stderr}"));
    }
    Ok(stdout)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn claim() -> WorkClaim {
        WorkClaim {
            schema: "setun.work.v1".into(),
            spec: "sum_list.v1".into(),
            module_hash: "a".repeat(64),
            input_hash: "b".repeat(64),
            prestate_hash: "c".repeat(64),
            output_hash: "d".repeat(64),
            poststate_hash: "e".repeat(64),
            values: vec![1, 2, 3],
            result: 6,
        }
    }
    #[test]
    fn host_can_configure_trusted_checker() {
        let verifier = WorkVerifier::new(checker(), &sha256(&fs::read(checker()).unwrap())).unwrap();
        assert!(verifier.verify_work(&claim()).is_ok());
    }
    #[test]
    fn wrong_vm_result_is_rejected_by_kernel() {
        let mut c = claim();
        c.result = 7;
        let error = verify_work(&c).unwrap_err();
        assert!(error.contains("Lean rejected"), "{error}");
    }
    #[test]
    fn receipt_binds_every_execution_field() {
        let c = claim();
        let receipt = verify_work(&c).unwrap();
        assert!(receipt.matches(&c));
        let original = serde_json::to_value(&c).unwrap();
        for key in [
            "module_hash",
            "input_hash",
            "prestate_hash",
            "output_hash",
            "poststate_hash",
            "schema",
            "spec",
        ] {
            let mut changed = original.clone();
            changed[key] = serde_json::json!("f".repeat(64));
            assert!(
                !receipt.matches(&serde_json::from_value(changed).unwrap()),
                "{key}"
            );
        }
        let mut changed = c.clone();
        changed.values[0] = 9;
        assert!(!receipt.matches(&changed));
        changed = c;
        changed.result = 9;
        assert!(!receipt.matches(&changed));
        assert_eq!(receipt.to_json()["axioms"], serde_json::json!([]));
        assert!(receipt.to_json()["checker_version"]
            .as_str()
            .unwrap()
            .contains("4.34.1"));
    }
    #[test]
    fn missing_checker_fails_closed() {
        let error = verify_with_checker(&claim(), std::path::Path::new("/nonexistent/setun-lean"))
            .unwrap_err();
        assert!(error.contains("checker unavailable"));
    }
    #[test]
    fn configured_checker_digest_mismatch_fails_closed() {
        assert!(WorkVerifier::new(checker(), &"0".repeat(64)).is_err());
    }
    #[test]
    fn arbitrary_proof_is_not_an_input() {
        let mut c = serde_json::to_value(claim()).unwrap();
        c["proof"] = serde_json::json!("by sorry");
        assert!(serde_json::from_value::<WorkClaim>(c).is_err());
        for forbidden in [
            "sorry",
            "admit",
            "axiom ",
            "native_decide",
            "unsafe",
            "#eval",
        ] {
            assert!(!TEMPLATE.contains(forbidden));
        }
    }
    #[test]
    fn parallel_verification_keeps_receipts_isolated() {
        let threads = (0..2)
            .map(|_| std::thread::spawn(|| verify_work(&claim()).unwrap()))
            .collect::<Vec<_>>();
        for t in threads {
            assert!(t.join().unwrap().matches(&claim()));
        }
    }
    #[test]
    fn empty_and_maximum_lists_are_kernel_checked() {
        let mut c = claim();
        c.values = vec![];
        c.result = 0;
        verify_work(&c).unwrap();
        c.values = vec![1_000_000; 128];
        c.result = 128_000_000;
        verify_work(&c).unwrap();
    }
    #[test]
    fn checker_timeout_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let error = run_checker(
            std::path::Path::new("/bin/sleep"),
            &[std::ffi::OsStr::new("20")],
            dir.path(),
        )
        .unwrap_err();
        assert!(error.contains("timeout"));
    }
    #[test]
    fn checker_output_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run_checker(std::path::Path::new("/usr/bin/yes"), &[], dir.path()).is_err());
        assert!(fs::metadata(dir.path().join("stdout")).unwrap().len() <= 65536);
    }
    #[test]
    fn actual_lean_accepts_sum() {
        assert!(verify_work(&claim()).is_ok());
    }
}
