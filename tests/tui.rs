#[path = "../src/tui.rs"]
#[allow(dead_code)]
mod tui;
use serde_json::json;
use tui::{Key, Kind};

#[test]
fn terminal_text_cannot_inject_escape_sequences() {
    assert_eq!(tui::safe_text("hello\x1b[2J\rworld\x07"), "hello[2Jworld");
    let mut view = tui::View::default();
    let cell = view
        .event(&json!({"kind":"assistant","data":{"message":{"content":"a\x1b[2Jb"}}}))
        .unwrap();
    assert!(!cell.lines(40).join("").contains("\x1b[2J"));
}

#[test]
fn assistant_event_becomes_a_wrapped_cell_and_tracks_session() {
    let mut view = tui::View::default();
    let event = json!({"session":"abc","kind":"assistant","data":{"message":{"content":"Hello **there** friend","role":"assistant"}}});
    let cell = view.event(&event).unwrap();
    assert_eq!(cell.kind, Kind::Assistant);
    assert_eq!(view.session.as_deref(), Some("abc"));
    let lines = cell.lines(12);
    assert!(lines.len() > 2, "{lines:?}");
    assert!(lines[1].starts_with("• Hello"), "{lines:?}");
}

#[test]
fn tool_cells_summarise_shell_wasm_and_frames() {
    let mut view = tui::View::default();
    assert!(view.event(&json!({"kind":"tool_started","data":{"call":{"id":"c1","name":"shell","arguments":"{\"command\":\"ls -la\"}"}}})).is_none());
    assert_eq!(view.activity, "Running shell");
    let cell = view.event(&json!({"kind":"tool_completed","data":{"call_id":"c1","output":{"result":{"stdout":"a\nb\n","stderr":"","exit_code":2}}}})).unwrap();
    assert_eq!(cell.title, "**Ran** `ls -la`");
    assert_eq!(cell.detail, ["a", "b", "exit 2"]);

    view.event(&json!({"kind":"tool_started","data":{"call":{"id":"c2","name":"wasm_run","arguments":"{\"code\":\"1+1\",\"name\":\"n\"}"}}}));
    let cell = view.event(&json!({"kind":"tool_completed","data":{"call_id":"c2","output":{"result":{"execution_handle":"h","result":2,"stdout":"","verified":true}}}})).unwrap();
    assert_eq!(cell.title, "**WASM** ran `n`");
    assert!(cell.detail.iter().any(|l| l.contains("result 2") && l.contains("Lean verified")));

    let cell = view
        .event(&json!({"kind":"frame_pushed","data":{"frame":"0123456789abcdef","task":"child"}}))
        .unwrap();
    assert_eq!(cell.title, "**Frame pushed** `01234567`");
    assert_eq!(view.depth, 1);
    view.event(&json!({"kind":"frame_returned","data":{"frame":"0123456789abcdef","summary":"done","unresolved":["q?"]}}));
    assert_eq!(view.depth, 0);
    let stop = view
        .event(&json!({"kind":"session_stopped","data":{"reason":"cancelled","usage":{"tokens":5}}}))
        .unwrap();
    assert_eq!(stop.kind, Kind::Error);
    assert_eq!(view.usage["tokens"], 5);
}

#[test]
fn key_parser_handles_utf8_arrows_paste_and_split_sequences() {
    let (mut pending, mut paste) = (b"a\xd0\xb6\x1b[A\r\n\x03\x1b[200~x\ry\x1b[20".to_vec(), None);
    let keys = tui::parse(&mut pending, &mut paste);
    assert_eq!(
        keys,
        [Key::Char('a'), Key::Char('ж'), Key::Up, Key::Enter, Key::Newline, Key::Ctrl(b'c')]
    );
    pending.extend_from_slice(b"1~\x1b");
    assert_eq!(tui::parse(&mut pending, &mut paste), [Key::Paste("x\ny".into()), Key::Esc]);
    assert!(pending.is_empty() && paste.is_none());
}
