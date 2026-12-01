//! Diagnostic subcommands shipped in the multicall `capsulad` binary.
//!
//! Tools work independently of the daemon and access system interfaces
//! directly (sysfs, evdev, PulseAudio, D-Bus). `capbt` remains a standalone
//! diagnostic process, not an in-daemon `BtHandle`; in-daemon extensions use
//! `crate::bluetooth`. `no custom IPC`; `capsulad capbt` can conflict with a
//! running daemon's BlueZ Agent1/A2DP ownership. Tools are gradually optional.

pub(crate) mod animctl;
pub(crate) mod capbt;
pub(crate) mod capplay;
pub(crate) mod ledctl;
pub(crate) mod touchctl;

pub(crate) const TOOLS: &[&str] = &["ledctl", "animctl", "touchctl", "capplay", "capbt"];

/// Shared synchronous tool front-end: parse, log, load config (exit 2), run (exit 1).
pub(crate) fn run_with_config<T: clap::Parser>(
    argv: Vec<std::ffi::OsString>,
    level: &str,
    tool: &str,
    config_error_prefix: &str,
    run_cmd: impl FnOnce(&crate::config::Config, T) -> crate::error::CapResult<()>,
) -> i32 {
    let args = T::parse_from(argv);
    crate::logging::init(level);
    let cfg = match load_config_or_exit(config_error_prefix) {
        Ok(c) => c,
        Err(code) => return code,
    };
    if let Err(e) = run_cmd(&cfg, args) {
        eprintln!("{tool}: {e}");
        return 1;
    }
    0
}

pub(crate) fn load_config_or_exit(config_error_prefix: &str) -> Result<crate::config::Config, i32> {
    match crate::config::Config::load() {
        Ok(c) => Ok(c),
        Err(e) => {
            eprintln!("{config_error_prefix}config error: {e}");
            Err(2)
        }
    }
}

/// Ctrl-C / SIGTERM exit for tools with background readers; `_exit` is async-signal-safe.
pub(crate) fn install_exit_on_signal() {
    extern "C" fn on_signal(_sig: libc::c_int) {
        unsafe { libc::_exit(130) };
    }
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
}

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
