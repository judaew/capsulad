mod animctl;
mod capbt;
mod capplay;
mod daemon;
mod ledctl;
mod touchctl;

use std::ffi::OsString;

const TOOLS: &[&str] = &["ledctl", "animctl", "touchctl", "capplay", "capbt"];

fn basename(arg: &std::ffi::OsStr) -> String {
    std::path::Path::new(arg)
        .file_name()
        .unwrap_or(arg)
        .to_string_lossy()
        .into_owned()
}

fn dispatch(tool: &str, argv: Vec<OsString>) -> i32 {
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

fn main() {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let prog = basename(argv.first().map(|s| s.as_os_str()).unwrap_or_default());

    // argv[0] multicall dispatch (e.g. symlink ledctl -> capsulad).
    if TOOLS.contains(&prog.as_str()) {
        std::process::exit(dispatch(&prog, argv));
    }

    // `capsulad <tool> ...` subcommand dispatch.
    if argv.len() > 1 {
        let sub = argv[1].to_string_lossy().into_owned();
        if TOOLS.contains(&sub.as_str()) {
            let mut tool_argv = Vec::with_capacity(argv.len() - 1);
            tool_argv.push(OsString::from(&sub));
            tool_argv.extend(argv.into_iter().skip(2));
            std::process::exit(dispatch(&sub, tool_argv));
        }
    }

    std::process::exit(daemon::run(argv));
}
