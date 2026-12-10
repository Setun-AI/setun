//! Scripted decisions, real import-free WASM execution and actual pinned Lean checker.
use serde_json::json;
use setun::{
    mem::RequiredWork,
    model::{Config, Limits, Policy},
    runtime::Runtime,
    scratch::RunArgs,
};
fn run(rt: &Runtime, session: &str, frame: &str, name: &str, code: &str) -> serde_json::Value {
    rt.wasm_run(
        session,
        frame,
        RunArgs {
            code: code.into(),
            name: Some(name.into()),
            fuel: None,
            verify_spec: None,
            reset: false,
        },
    )
    .unwrap()
}
#[test]
fn required_sum_work_rejects_missing_forged_and_other_task_execution_then_checks_real_lean() {
    let root = std::env::temp_dir().join(format!("setun-required-work-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    rt.set_lean_bin(std::env::var_os("SETUN_LEAN_BIN").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".elan/toolchains/leanprover--lean4---v4.34.1/bin/lean")));
    let mut state = rt
        .start(
            "sum",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::WasmMem,
                limits: Limits::default(),
            },
        )
        .unwrap();
    rt.mem_command_with_requirement(
        &mut state,
        "todo",
        json!({"op":"todo","title":"sum required","children":[],"parent_id":null}),
        Some(RequiredWork {
            spec_id: "sum_list.v1".into(),
            values: vec![1, 2, 3],
        }),
    )
    .unwrap();
    rt.mem_command(&mut state, "enter", json!({"op":"next"}))
        .unwrap();
    let task = state.active.clone();
    let version = state.memory.as_ref().unwrap().version;
    assert!(
        rt.mem_command(
            &mut state,
            "missing",
            json!({"op":"pop","result":"done","evidence":[],"unresolved":[]})
        )
        .is_err()
    );
    let forged = rt
        .store
        .artifact(&serde_json::to_vec(&json!({"verified":true,"result":6})).unwrap())
        .unwrap();
    assert!(
        rt.mem_command(
            &mut state,
            "forged",
            json!({"op":"pop","result":"done","evidence":[forged],"unresolved":[]})
        )
        .is_err()
    );
    run(
        &rt,
        &state.id,
        "different-task",
        "other",
        "state.values = [1,2,3]; 0",
    );
    let sum = "let total = 0; for n in state.values { total += n; } total";
    let unrelated = run(&rt, &state.id, "different-task", "other", sum);
    assert!(rt.mem_command(&mut state,"unrelated",json!({"op":"pop","result":"done","evidence":[unrelated["execution_handle"]],"unresolved":[]})).is_err());
    assert_eq!(state.active, task);
    assert_eq!(state.memory.as_ref().unwrap().version, version);
    run(
        &rt,
        &state.id,
        &task,
        "matching",
        "state.values = [1,2,3]; 0",
    );
    let matching = run(&rt, &state.id, &task, "matching", sum);
    let completed=rt.mem_command(&mut state,"complete",json!({"op":"pop","result":"sum is six","evidence":[matching["execution_handle"]],"unresolved":[]})).unwrap();
    assert_eq!(completed["completion"]["verified"], true);
    assert_ne!(state.active, task);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn required_work_creation_rejects_inputs_outside_concrete_checker_bounds() {
    let root = std::env::temp_dir().join(format!("setun-required-bounds-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut s = rt
        .start(
            "sum",
            Config {
                endpoint: "fixture://scripted".into(),
                model: "fixture".into(),
                key_env: "unused".into(),
                shell: false,
                policy: Policy::WasmMem,
                limits: Limits::default(),
            },
        )
        .unwrap();
    for values in [vec![1; 129], vec![1000001]] {
        assert!(
            rt.mem_command_with_requirement(
                &mut s,
                "bounds",
                json!({"op":"todo","title":"sum","children":[],"parent_id":null}),
                Some(RequiredWork {
                    spec_id: "sum_list.v1".into(),
                    values
                })
            )
            .is_err()
        );
    }
    assert_eq!(rt.store.mem_head("main").unwrap(), 0);
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
