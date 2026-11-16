use slint_build::{CompilerConfiguration, EmbedResourcesKind};

fn main() {
    // The icons (ui/icons/*.svg) are embedded in the binary, not read from the source tree.
    let config = CompilerConfiguration::new().embed_resources(EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/shell.slint", config).expect("compile ui/shell.slint");
}
