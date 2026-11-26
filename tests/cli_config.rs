//! CLI exit-code regression: a semantically invalid config must stop every
//! utility with code 2 instead of silently falling back to defaults.

use std::process::Command;

fn invalid_config() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("capsula-bad-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("capsulad.conf");
        // Config::load() logs per-key errors and ignores them; TAP_MS=0 is a
        // semantic validation failure, which is fatal for every binary.
        std::fs::write(&path, "CAPSULA_TAP_MS=0\n").unwrap();
        dir
    });
    dir.join("capsulad.conf")
}

#[test]
fn bad_config_exits_two_in_all_cli_tools() {
    let config = invalid_config();
    let cases: &[(&str, &[&str], &str)] = &[
        (
            "capplay",
            &["--list-formats"],
            env!("CARGO_BIN_EXE_capplay"),
        ),
        (
            "touchctl",
            &["--human", "--count", "1"],
            env!("CARGO_BIN_EXE_touchctl"),
        ),
        ("animctl", &["list"], env!("CARGO_BIN_EXE_animctl")),
        ("capbt", &["status"], env!("CARGO_BIN_EXE_capbt")),
    ];

    for (name, args, bin) in cases {
        let out = Command::new(bin)
            .args(*args)
            .env("CAPSULA_CONFIG_FILE", &config)
            .output()
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{name} must fail config validation with code 2; stderr: {stderr}"
        );
        assert!(
            stderr.contains("config error"),
            "{name} must report the config error; stderr: {stderr}"
        );
    }
}
