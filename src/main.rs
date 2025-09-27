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
use line_index::LineCol;
use tower_lsp_server::{LspService, Server};
use tree_sitter::{Language, Node, Parser};

use crate::lang_server::Backend;

mod lang_server;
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

fn find_errors(node: &Node, source: &str) -> bool {
    let mut found = false;

    if node.is_error() {
        let pos = node.start_position();
        let text = &source[node.byte_range()];
        println!("Error at {}:{}: {:?}", pos.row + 1, pos.column + 1, text);
        found = true;
    }

    for i in 0..node.child_count() {
        if let Some(child) = node.child(i) {
            found |= find_errors(&child, source);
        }
    }

    found
}

/// LSP
#[derive(clap::Parser)]
struct Args {
    /// Path to the directory containing Arma's data.pak files
    #[clap(long, short)]
    data_dir: PathBuf,
}

#[tokio::main]
async fn main() -> color_eyre::Result<()> {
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

    let mut classes = Vec::new();

    for file in source_files.iter().flatten() {
        let data = read_file_data(file)
            .await
            .with_context(|| format!("reading file {}", file.as_str()))
            .expect("failed to read file");

        let Ok(source_code) = std::str::from_utf8(data.as_slice()) else {
            continue;
            // std::fs::write("bad.bin", data.as_slice()).expect("failed to write bad.bin");
            // panic!("failed to parse UTF8 text. data was written to bad.bin");
        };

        let line_index = line_index::LineIndex::new(source_code);

        let tree = parser.parse(source_code, None).unwrap();

        let root = tree.root_node();
        let mut doc_lines = Vec::new();
        for i in 0..root.child_count() {
            let Some(child) = root.child(i) else {
                continue;
            };

            match child.grammar_name() {
                "decl_class" => {
                    let Some(typename) = child.child_by_field_name("typename") else {
                        continue;
                    };

                    let documentation = if doc_lines.is_empty() {
                        None
                    } else {
                        Some(
                            doc_lines
                                .iter()
                                .map(|line: &Node<'_>| {
                                    source_code[line.byte_range()][3..].trim().to_string()
                                })
                                .collect::<Vec<_>>(),
                        )
                    };

                    classes.push((
                        source_code[typename.byte_range()].to_string(),
                        documentation,
                    ));
                    doc_lines.clear();
                }
                "doc_line" => {
                    doc_lines.push(child);
                }
                _ => {
                    doc_lines.clear();
                    continue;
                }
            }
        }

        // // Debug information
        // if root.has_error() {
        //     match file.as_str() {
        //         "/scripts/Game/game.c"
        //         | "/scripts/GameCode/Components/SCR_DamageManagerComponent.c"
        //         | "/scripts/Game/generated/Components/DamageManagerComponent.c"
        //         | "/scripts/Game/DataCollection/SCR_DataCollectorCommunicationComponent.c"
        //         | "/scripts/Game/generated/DamageEffects/BaseDamageEffect.c" => {
        //             continue;
        //         }
        //         _ => {}
        //     }

        //     println!("Error detected");

        //     println!("{}", file.as_str());
        //     // println!("{}", root.to_sexp());

        //     // for i in 0..root.child_count() {
        //     //     let Some(child) = root.child(i) else {
        //     //         continue;
        //     //     };

        //     //     if child.kind() == "decl_class" {
        //     //         let Some(class_name_node) = child.child_by_field_name("typename") else {
        //     //             continue;
        //     //         };

        //     //         let class_name =
        //     //             &source_code[class_name_node.start_byte()..class_name_node.end_byte()];
        //     //         panic!("{class_name}");
        //     //     }
        //     // }
        //     if !find_errors(&root, source_code) {
        //         // println!("{}", root.to_sexp());
        //     }
        //     println!();
        //     println!("{source_code}");
        //     break;
        // }
    }

    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(|client| Backend::new(client, classes));
    Server::new(stdin, stdout, socket).serve(service).await;

    Ok(())
}
