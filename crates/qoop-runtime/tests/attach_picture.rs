//! A picture attached on the phone: the daemon keeps it where only its user can read it,
//! under a name it makes, and a paste of its path reaches the program with the bracketed
//! paste markers exactly when the program asked for them. Claude Code attaches a pasted
//! picture path and keeps a typed one as text, so the markers are the feature.

use std::os::unix::fs::PermissionsExt;

use base64::Engine as _;
use qoop_runtime::control::{ControlRequest, ControlResponse};
use qoop_runtime::daemon::ClientWire;
use qoop_testkit::{PATIENCE, TestDaemon};

fn upload(ext: &str, data: String) -> ControlRequest {
    ControlRequest::SaveUpload {
        id: format!("u-{ext}-{}", data.len()),
        ext: ext.into(),
        data,
        terminal: None,
    }
}

#[tokio::test]
async fn an_upload_is_kept_private_under_a_name_the_daemon_makes() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("phone").await;
    let bytes = b"\x89PNG not really".to_vec();
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let answer = c
        .control(&upload("png", data), PATIENCE)
        .await
        .expect("an answer");
    let ControlResponse::Uploaded { path, .. } = answer else {
        panic!("not kept: {answer:?}");
    };
    let path = std::path::PathBuf::from(path);
    assert!(
        path.starts_with(d.dir()),
        "{} is outside the daemon's own dir",
        path.display()
    );
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("png"));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "readable by others: {mode:o}");

    // Not a picture, or too big: refused before anything is written.
    for request in [
        upload("sh", "aGk=".into()),
        upload("../x", "aGk=".into()),
        upload(
            "jpg",
            "A".repeat(qoop_runtime::daemon::MAX_UPLOAD / 3 * 4 + 8),
        ),
    ] {
        let answer = c.control(&request, PATIENCE).await.expect("an answer");
        assert!(
            matches!(answer, ControlResponse::Failed { .. }),
            "kept: {answer:?}"
        );
    }
    let kept = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(kept, 1, "a refused upload left a file behind");
}

#[tokio::test]
async fn a_paste_wears_the_markers_only_when_the_program_asked() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("phone").await;
    // `cat -v` shows the escape bytes it reads as `^[`, so the markers are visible.
    // The mode is on once the marker after it is on screen: the engine reads in order.
    c.input(b"printf '\\033[?2004h'; echo ON_$((6*7)); cat -v\n")
        .await;
    assert!(c.wait_for_text("ON_42", PATIENCE).await);
    // Escapes inside the paste are dropped, so no end marker survives, whole or spliced
    // back together from the pieces around a whole one.
    c.send(&ClientWire::Paste {
        bytes: b"/tmp/a.png\x1b[2\x1b[201~01~rm".to_vec(),
    })
    .await;
    c.input(b"\n").await;
    assert!(
        c.wait_for_text("^[[200~/tmp/a.png[2[201~01~rm^[[201~", PATIENCE)
            .await,
        "the bracketed paste did not arrive as one paste"
    );

    // Off again: the same paste arrives bare.
    // End of input, not ctrl-c: a SIGINT lets the dying `cat` read the next line first.
    c.input(b"\x04").await;
    c.input(b"printf '\\033[?2004l'; echo OFF_$((6*7)); cat -v\n")
        .await;
    assert!(c.wait_for_text("OFF_42", PATIENCE).await);
    c.forget_seen();
    c.send(&ClientWire::Paste {
        bytes: b"PLAIN_$((6*7))".to_vec(),
    })
    .await;
    c.input(b"\n").await;
    assert!(c.wait_for_text("PLAIN_$((6*7))", PATIENCE).await);
    let screen = c.screen(c.default_stream()).unwrap().lines.join("\n");
    let last = screen.lines().rfind(|l| l.contains("PLAIN_")).unwrap();
    assert!(
        !last.contains("^[[200~"),
        "markers on a program that never asked: {last}"
    );
}

/// A program that does not read for a while gets each paste whole or not at all: one cut off
/// by the full queue would lose its end mark, and every later key would count as pasted.
#[tokio::test]
async fn a_paste_the_queue_cannot_hold_is_not_cut_off() {
    let d = TestDaemon::start().await;
    let mut c = d.attach("phone").await;
    let (go, got) = (d.dir().join("go"), d.dir().join("got"));
    c.input(
        format!(
            "stty raw -echo; printf '\\033[?2004h'; echo ON_$((6*7)); \
             until [ -e '{}' ]; do sleep 0.05; done; cat > '{}'\n",
            go.display(),
            got.display()
        )
        .as_bytes(),
    )
    .await;
    assert!(c.wait_for_text("ON_42", PATIENCE).await);
    // More than the queue's megabyte.
    for _ in 0..12 {
        let bytes = [b"x".repeat(99).as_slice(), b"\n"].concat().repeat(1000);
        c.send(&ClientWire::Paste { bytes }).await;
    }
    std::fs::write(&go, "").expect("go");
    let deadline = std::time::Instant::now() + PATIENCE;
    let text = loop {
        c.input(b"KEY").await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let text = std::fs::read_to_string(&got).unwrap_or_default();
        if text.ends_with("KEY") {
            break text;
        }
        assert!(std::time::Instant::now() < deadline, "the key never came");
    };
    let (begun, ended) = (
        text.matches("\x1b[200~").count(),
        text.matches("\x1b[201~").count(),
    );
    assert!((1..12).contains(&begun), "{begun} pastes arrived");
    assert_eq!(begun, ended, "a paste arrived without its end");
}
