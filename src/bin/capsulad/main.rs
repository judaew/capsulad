//! Thin multicall wrapper. All dispatch and tool logic live in the library.

fn main() {
    std::process::exit(capsulad::run(std::env::args_os().collect()));
}
