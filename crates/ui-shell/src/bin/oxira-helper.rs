//! Helper program CEF starts for renderer, GPU and other subprocesses.
//! It lives in `Oxira.app/Contents/Frameworks/Oxira Helper*.app`.

fn main() {
    std::process::exit(engine_cef::run_helper());
}
