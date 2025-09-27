use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use clap::Parser as _;
use color_eyre::eyre::ContextCompat;
use enfusion_pak::{
    pak_vfs::PakVfs,
    vfs::async_vfs::{AsyncOverlayFS, AsyncVfsPath},
};
use futures::StreamExt;
use tree_sitter::{Language, Node, Parser};

mod wrapper;

unsafe extern "C" {
    unsafe fn tree_sitter_enforce() -> Language;
}

async fn load_pak_files<P: AsRef<Path>>(dir: P) -> color_eyre::Result<AsyncVfsPath> {
    let dir = dir.as_ref();
    let mut read_dir = tokio::fs::read_dir(dir).await?;
    let mut pak_files = Vec::new();
    while let Some(entry) = read_dir.next_entry().await? {
        let path = entry.path();
        if path.extension().map(|ext| ext == "pak").unwrap_or(false) {
            let parsed_file = wrapper::parse_pak_file(path)?;
            let vfs = PakVfs::new(Arc::new(parsed_file));

            pak_files.push(AsyncVfsPath::new(vfs));
        }
    }

    let async_overlay_fs = AsyncVfsPath::new(AsyncOverlayFS::new(&pak_files));

    Ok(async_overlay_fs)
}

pub async fn read_file_data(path: &AsyncVfsPath) -> Option<Vec<u8>> {
    let metadata = path.metadata().await.ok()?;
    let mut reader = path.open_file().await.ok()?;
    let mut file_data = Vec::with_capacity(metadata.len as usize);

    async_std::io::copy(&mut reader, &mut file_data)
        .await
        .expect("failed to copy data");

    Some(file_data)
}

fn find_errors(node: &Node, source: &str) {
    if node.is_error() {
        let pos = node.start_position();
        let text = &source[node.byte_range()];
        println!("Error at {}:{}: {:?}", pos.row + 1, pos.column + 1, text);
    }

    for i in 0..node.child_count() {
        if let Some(child) = node.child(i) {
            find_errors(&child, source);
        }
    }
}

/// LSP
#[derive(clap::Parser)]
struct Args {
    /// Path to the directory containing Arma's data.pak files
    #[clap(long, short)]
    data_dir: PathBuf,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    // Get the language
    let language = unsafe { tree_sitter_enforce() };

    // Create parser
    let mut parser = Parser::new();
    parser.set_language(&language)?;

    let vfs = load_pak_files(&args.data_dir).await?;

    let source_files = vfs
        .walk_dir()
        .await?
        .map(|res| {
            let path = res.ok()?;

            if path.as_str().ends_with(".c") {
                Some(path)
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .await;

    for file in source_files.iter().flatten() {
        let data = read_file_data(file)
            .await
            .with_context(|| format!("reading file {}", file.as_str()))
            .expect("failed to read file");

        let source_code = std::str::from_utf8(data.as_slice()).expect("failed to parse UTF-8 text");

        let tree = parser.parse(source_code, None).unwrap();

        let root = tree.root_node();

        // Debug information
        if root.has_error() {
            println!("{}", file.as_str());
            println!("Root has error: {}", root.has_error());
            find_errors(&root, source_code);
            println!();
            println!("{source_code}");
            break;
        }
    }

    Ok(())
}
