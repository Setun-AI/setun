use std::process::Command;
#[test]
fn chat_help_is_available_without_workspace_or_provider() {
    let binary =
        std::env::var("SETUN_TUI_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_setun").into());
    let out = Command::new(binary)
        .args(["chat", "--help"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("/help"));
}
#[test]
fn real_pty_dialogue_keeps_session_and_provider_across_turns() {
    let binary =
        std::env::var("SETUN_TUI_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_setun").into());
    let script = r#"
import os, pty, select, subprocess, sys, tempfile, time, json
with tempfile.TemporaryDirectory() as work:
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(sys.argv[1], [sys.argv[1], 'chat', '--workspace', work, '--endpoint', 'fixture://scripted', '--model', 'deterministic-fixture', '--tokens', '1000000'])
    text = b''
    def until(needle):
        global text
        end = time.monotonic() + 30
        while needle not in text:
            assert time.monotonic() < end, text.decode(errors='replace')
            if select.select([fd], [], [], .1)[0]:
                text += os.read(fd, 65536)
        seen = text
        text = b''
        return seen
    try:
        until(b'Ask Setun')
        os.write(fd, b'fixture-root\r')
        first = until(b'cobalt-17')
        assert b'Frame pushed' in first and b'Frame returned' in first and b'Inspected' in first, first
        os.write(fd, b'follow up please\r')
        until(b'Fixture continuation completed')
        os.write(fd, b'/status\r')
        status = until(b'Frames  ')
        assert b'Tokens' in status and b'frame memory' in status, status
        os.write(fd, b'/tree\r')
        until(b'Frame tree')
        os.write(fd, b'/quit\r')
        _, code = os.waitpid(pid, 0)
        assert code == 0, code
        import sqlite3
        db = sqlite3.connect(os.path.join(work, '.setun', 'store.sqlite'))
        rows = db.execute("select distinct session from events where kind='continued'").fetchall()
        assert len(rows) == 1, rows
        print('real PTY two turns, tools, status, clean exit: passed')
    finally:
        try: os.kill(pid, 9)
        except ProcessLookupError: pass
        os.close(fd)
"#;
    let out = Command::new("python3")
        .args(["-c", script, &binary])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
#[test]
fn real_pty_ctrl_c_preserves_session_and_ctrl_d_exits() {
    let binary =
        std::env::var("SETUN_TUI_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_setun").into());
    let script = r#"
import os, pty, select, sys, tempfile, time, sqlite3
with tempfile.TemporaryDirectory() as work:
    pid, fd = pty.fork()
    if pid == 0:
        os.execv(sys.argv[1], [sys.argv[1], 'chat', '--workspace', work, '--endpoint', 'fixture://scripted', '--model', 'deterministic-fixture', '--enable-shell'])
    data = b''
    def until(needle):
        global data
        end = time.monotonic() + 12
        while needle not in data:
            assert time.monotonic() < end, data
            if select.select([fd], [], [], .1)[0]:
                try: chunk = os.read(fd, 65536)
                except OSError: raise AssertionError(data)
                assert chunk, data
                data += chunk
        seen = data
        data = b''
        return seen
    try:
        until(b'Ask Setun')
        os.write(fd, b'shell-crash\r')
        until(b'Running shell')
        deadline = time.monotonic() + 5
        while not os.path.exists(os.path.join(work, 'marker')):
            assert time.monotonic() < deadline
            time.sleep(.02)
        os.write(fd, b'\x03')
        until(b'Turn cancelled')
        os.write(fd, b'/status\r')
        assert b'Session' in until(b'Frames  ')
        os.write(fd, b'\x03')
        until(b'again to quit')
        os.write(fd, b'x\x7f\x04')
        until(b'Goodbye')
        _, code = os.waitpid(pid, 0)
        assert code == 0, code
        assert open(os.path.join(work, 'marker')).read() == 'started'
        db = sqlite3.connect(os.path.join(work, '.setun', 'store.sqlite'))
        assert db.execute("select count(*) from events where kind='session_stopped'").fetchone()[0] == 1
        print('real shell cancellation, persisted session, idle interrupt, EOF: passed')
    finally:
        try: os.kill(pid, 9)
        except ProcessLookupError: pass
        os.close(fd)
"#;
    let out = Command::new("python3")
        .args(["-c", script, &binary])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
