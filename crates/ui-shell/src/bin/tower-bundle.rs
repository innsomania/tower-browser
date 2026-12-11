//! Builds `Tower Browser.app` from a staging folder: `tower-bundle <stage> <out>`.
//! Used by `scripts/run-cef.sh`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [stage, out] = args.as_slice() else {
        eprintln!("usage: tower-bundle <stage-folder> <output-folder>");
        std::process::exit(2);
    };
    match engine_cef::bundle::build(stage.as_ref(), out.as_ref()) {
        Ok(app) => println!("{}", app.display()),
        Err(err) => {
            eprintln!("tower-bundle: {err}");
            std::process::exit(1);
        }
    }
}
