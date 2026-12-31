use std::{fs, process::Command};

#[test]
fn one_json_value_without_tty_or_private_data() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("package.json"), "private-file-canary").unwrap();
    fs::create_dir(root.join("node_modules")).unwrap();
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = socket.local_addr().unwrap().port();
    let run = |path: &std::path::Path| {
        let result = Command::new(env!("CARGO_BIN_EXE_ghost"))
            .args(["scan", "--json"])
            .arg(path)
            .env("GHOST_TEST", "private-env-canary")
            .output()
            .unwrap();
        let text = String::from_utf8(result.stdout).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(
            !text.contains('\x1b')
                && !text.contains("private-file-canary")
                && !text.contains("private-env-canary")
        );
        (
            result.status.code().unwrap(),
            serde_json::from_str::<serde_json::Value>(&text).unwrap(),
        )
    };
    let (code, report) = run(&root);
    assert_eq!(report["version"], 1);
    assert_eq!(report["artifacts"].as_array().unwrap().len(), 1);
    assert_eq!(report["artifacts"][0]["size"], report["total"]);
    assert!(report["listeners"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["port"] == port && l["pid"] == std::process::id()));
    assert_eq!(
        code,
        if report["ports_status"] == "success" {
            0
        } else {
            3
        }
    );
    let (code, report) = run(&root.join("missing"));
    assert_eq!(code, 1);
    assert_eq!(report["disk_status"], "failure");
    assert!(report["total"]["bytes"].is_null());
    assert!(!report["issues"].as_array().unwrap().is_empty());
}
