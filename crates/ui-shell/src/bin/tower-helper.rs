//! Helper program CEF starts for renderer, GPU and other subprocesses.
//! It lives in `Tower.app/Contents/Frameworks/Tower Helper*.app`.

fn main() {
    std::process::exit(engine_cef::run_helper());
}
