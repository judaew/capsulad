//! Diagnostic subcommands shipped in the multicall `capsulad` binary.
//!
//! Tools work independently of the daemon and access system interfaces
//! directly (sysfs, evdev, PulseAudio, D-Bus). They are internal to the
//! crate: the public surface is [`crate::run`] only.

pub(crate) mod animctl;
pub(crate) mod capbt;
pub(crate) mod capplay;
pub(crate) mod ledctl;
pub(crate) mod touchctl;

pub(crate) const TOOLS: &[&str] = &["ledctl", "animctl", "touchctl", "capplay", "capbt"];

pub(crate) fn dispatch(tool: &str, argv: Vec<std::ffi::OsString>) -> i32 {
    match tool {
        "ledctl" => ledctl::run(argv),
        "animctl" => animctl::run(argv),
        "touchctl" => touchctl::run(argv),
        "capplay" => capplay::run(argv),
        "capbt" => capbt::run(argv),
        _ => {
            eprintln!("capsulad: unknown tool '{tool}'");
            2
        }
    }
}
