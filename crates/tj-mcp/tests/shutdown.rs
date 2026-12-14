//! The server stops on SIGTERM while its client still holds stdin open, as
//! Claude Code does when it ends a session: it signals first and kills the
//! server if it has not exited within a moment.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn sigterm_stops_the_server_while_stdin_stays_open() {
    let data = tempfile::tempdir().expect("temp data dir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_task-journal-mcp"))
        .env("TASK_JOURNAL_DATA_DIR", data.path())
        .current_dir(data.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start task-journal-mcp");

    // Once the server has answered, it is blocked reading the next request.
    let mut stdin = child.stdin.take().expect("server stdin");
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"shutdown-test","version":"0"}}}}}}"#
    )
    .expect("write initialize");
    stdin.flush().expect("flush initialize");

    let stdout = child.stdout.take().expect("server stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Some(Ok(line)) = BufReader::new(stdout).lines().next() {
            let _ = tx.send(line);
        }
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the server answered initialize");

    let signalled = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("run kill");
    assert!(signalled.success(), "kill -TERM failed");

    let started = Instant::now();
    let mut exited = None;
    while started.elapsed() < Duration::from_secs(3) {
        if let Some(status) = child.try_wait().expect("poll the server") {
            exited = Some(status);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let _ = child.kill();
    let _ = child.wait();
    drop(stdin);

    assert!(
        exited.is_some(),
        "the server was still running 3 s after SIGTERM with stdin open"
    );
}
