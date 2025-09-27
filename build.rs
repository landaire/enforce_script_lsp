use std::path::{Path, PathBuf};

fn main() {
    let base_dir = Path::new("/Users/lander/src/tree-sitter-enforce");
    let dir = base_dir.join("src");

    cc::Build::new()
        .include(&dir)
        .file(dir.join("parser.c"))
        .compile("tree-sitter-enforce");

    println!("cargo:rerun-if-changed=/Users/lander/src/tree-sitter-enforce/");
}
