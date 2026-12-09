use serde_json::json;
use setun::{
    model::{Config, Limits, Policy, message},
    runtime::Runtime,
};
fn config() -> Config {
    Config {
        endpoint: "fixture://scripted".into(),
        model: "fixture".into(),
        key_env: "unused".into(),
        shell: false,
        policy: Policy::WasmMem,
        limits: Limits {
            turns: 0,
            ..Limits::default()
        },
    }
}
#[test]
fn final_blocks_this_goals_unentered_tasks_but_not_unrelated_older_plans() {
    let root = std::env::temp_dir().join(format!("setun-mem-final-{}", setun::control::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut rt = Runtime::open(&root, false).unwrap();
    let mut first = rt.start("first", config()).unwrap();
    rt.mem_command(
        &mut first,
        "create",
        json!({"op":"todo","title":"old open plan","children":[],"parent_id":null}),
    )
    .unwrap();
    first.pending_final = true;
    first
        .frame_mut()
        .messages
        .push(message("assistant", "done"));
    rt.drive(&mut first).unwrap();
    assert_eq!(first.status, "turn_budget");
    let mut second = rt.start("unrelated task", config()).unwrap();
    second.pending_final = true;
    second
        .frame_mut()
        .messages
        .push(message("assistant", "unrelated complete"));
    rt.drive(&mut second).unwrap();
    assert_eq!(second.status, "completed");
    drop(rt);
    std::fs::remove_dir_all(root).unwrap();
}
