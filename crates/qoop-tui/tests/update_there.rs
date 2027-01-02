//! An update of the qoop on another machine, end to end but for the network: `ssh` is a script
//! that runs the command here, in the home of the machine it was asked for, and the release is
//! read from a directory.

use std::path::Path;
use std::process::Command;

use qoop_tui::link::{self, Update};

/// A qoop that says it is `version`, as a script.
fn says(version: &str) -> String {
    let hello = serde_json::json!({
        "version": version,
        "codec_generation": qoop_remote::CODEC_FLOOR,
        "platform": "linux",
    });
    format!(
        "#!/bin/sh\ncase \"$*\" in\n*--hello*) echo '{hello}' ;;\n*) echo 'qoop {version}' ;;\nesac\n"
    )
}

/// The release of 0.0.2 in the API's own shape.
fn release(dir: &Path) -> String {
    let asset = "qoop-x86_64-unknown-linux-gnu.tar.gz";
    std::fs::create_dir_all(dir.join("tags")).expect("tags");
    qoop_testkit::write_program(&dir.join("qoop"), says("0.0.2"));
    let packed = Command::new("/bin/sh")
        .args(["-c", &format!(
            "tar -czf {asset} qoop; {{ sha256sum {asset} 2>/dev/null || shasum -a 256 {asset}; }} > {asset}.sha256"
        )])
        .current_dir(dir)
        .status()
        .expect("sh");
    assert!(packed.success());
    let base = format!("file://{}", dir.display());
    let release = serde_json::json!({
        "tag_name": "v0.0.2",
        "assets": [
            {"name": asset, "url": format!("{base}/{asset}")},
            {"name": format!("{asset}.sha256"), "url": format!("{base}/{asset}.sha256")},
        ],
    });
    std::fs::write(dir.join("tags/v0.0.2"), release.to_string()).expect("release");
    base
}

/// A machine named `host` with qoop 0.0.1 on it, and a curl that fails when it has no way out.
fn machine(root: &Path, host: &str, way_out: bool) {
    let home = root.join(host);
    let shim = home.join("shim");
    std::fs::create_dir_all(home.join(".local/bin")).expect("bin");
    std::fs::create_dir_all(&shim).expect("shim");
    qoop_testkit::write_program(&home.join(".local/bin/qoop"), says("0.0.1"));
    qoop_testkit::write_program(
        &shim.join("uname"),
        "#!/bin/sh\ncase \"$1\" in -s) echo Linux ;; -m) echo x86_64 ;; esac\n",
    );
    if !way_out {
        qoop_testkit::write_program(&shim.join("curl"), "#!/bin/sh\nexit 7\n");
    }
}

/// The release is fetched by the machine it is for, and nothing of it crosses this one's link.
/// One that cannot fetch it is sent the binary instead, and ends with the same qoop.
#[test]
fn a_machine_fetches_its_own_update_and_is_sent_it_when_it_cannot() {
    let root = tempfile::tempdir().expect("root");
    let root = root.path();
    machine(root, "online.example", true);
    machine(root, "offline.example", false);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).expect("bin");
    // What came on stdin is kept: the binary, or nothing.
    qoop_testkit::write_program(
        &bin.join("ssh"),
        format!(
            "#!/bin/sh\nfor a; do host=$last; last=$a; done\n\
             unset XDG_CONFIG_HOME XDG_DATA_HOME QOOP_RUNTIME_DIR\n\
             HOME='{}'/$host; PATH=$HOME/shim:/usr/bin:/bin; export HOME PATH\n\
             tee -a \"$HOME/sent\" | /bin/sh -c \"$last\"\n",
            root.display()
        ),
    );
    let base = release(&root.join("release"));
    // SAFETY: the only test of this binary, before its runtime or any other thread exists.
    unsafe {
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.display()));
        std::env::set_var("XDG_CACHE_HOME", root.join("cache"));
        std::env::set_var("QOOP_RELEASE_BASE", base);
    }
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    for (host, sent) in [
        ("online.example", String::new()),
        ("offline.example", says("0.0.2")),
    ] {
        let done = rt.block_on(link::update(host, "0.0.2", false));
        assert!(
            matches!(&done, Ok(Update::OnDisk(version, None)) if version == "0.0.2"),
            "{host}: {}",
            done.err()
                .map_or_else(|| "another answer".into(), |e| e.to_string())
        );
        let read = |file: &str| std::fs::read_to_string(root.join(host).join(file)).expect(file);
        assert_eq!(read(".local/bin/qoop"), says("0.0.2"), "{host}");
        assert_eq!(read("sent"), sent, "{host}");
    }
}
