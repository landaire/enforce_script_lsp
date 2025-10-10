use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tokio::sync::RwLock;
use tower_lsp_server::jsonrpc::{Error, Result};
use tower_lsp_server::lsp_types::request::Completion;
use tower_lsp_server::lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    DidChangeTextDocumentParams, Documentation, InitializeParams, InitializeResult,
    InitializedParams, MarkupContent, MessageType, ServerCapabilities, TextDocumentSyncCapability,
    TextDocumentSyncKind,
};
use tower_lsp_server::{Client, LanguageServer, LspService, Server};
use tree_sitter::{InputEdit, Point};
use walkdir::WalkDir;

use crate::document::{Document, Item};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct PakSource(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct PakFilePath(pub String);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocumentLocation {
    PakFile(PakSource, PakFilePath),
    FileSystem(PathBuf),
}

pub struct Backend {
    client: Client,
    documents: RwLock<HashMap<DocumentLocation, Document>>,
}

impl Backend {
    pub fn new(client: Client, documents: HashMap<DocumentLocation, Document>) -> Self {
        Backend {
            client,
            documents: RwLock::new(documents),
        }
    }
}

async fn parse_dir(
    path: &str,
    client: &Client,
) -> std::io::Result<HashMap<DocumentLocation, Document>> {
    let mut results = HashMap::default();
    for entry in WalkDir::new(path) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }

        let path = entry.path();
        if let Some("c") = path.extension().and_then(|s| s.to_str()) {
            let Some(document) = Document::from_str(std::fs::read_to_string(path)?.as_str()) else {
                client
                    .log_message(MessageType::INFO, "Failed to read document")
                    .await;
                eprintln!("Failed to read document {:?}", path);
                continue;
            };

            results.insert(DocumentLocation::FileSystem(path.to_owned()), document);
        } else {
            client
                .log_message(MessageType::INFO, format!("Ignoring {:?}", path))
                .await;
        }
    }

    Ok(results)
}

impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        self.client
            .log_message(
                MessageType::INFO,
                format!("INITIALIZATION PARAMS: {:?}", params),
            )
            .await;

        // Walk the workspace to find .c files and parse them
        if let Some(folders) = params.workspace_folders {
            let mut documents = HashMap::new();
            for folder in folders {
                if let Some(scheme) = folder.uri.scheme()
                    && !scheme.eq_lowercase("file")
                {
                    self.client
                        .log_message(
                            MessageType::INFO,
                            format!("Ignoring workspace with scheme {scheme:?}"),
                        )
                        .await;

                    // We don't support non-local schemes
                    continue;
                }

                self.client
                    .log_message(
                        MessageType::INFO,
                        format!("Attempting to parse dir: {:?}", folder.uri.path().as_estr()),
                    )
                    .await;

                let results = parse_dir(folder.uri.path().as_str(), &self.client).await;

                match results {
                    Ok(results) => {
                        self.client
                            .log_message(
                                MessageType::INFO,
                                format!(
                                    "Successfully parsed {} (len={})",
                                    folder.uri.path().as_estr(),
                                    results.len()
                                ),
                            )
                            .await;

                        for doc in results.keys() {
                            self.client
                                .log_message(MessageType::INFO, format!("Parsed doc: {:?}", doc))
                                .await;
                        }

                        documents.extend(results);
                    }
                    Err(e) => {
                        self.client
                            .log_message(
                                MessageType::INFO,
                                format!("Failed to parse results! {e:?}"),
                            )
                            .await;
                    }
                }
            }

            for doc in documents.keys() {
                self.client
                    .log_message(MessageType::INFO, format!("Parsed doc: {:?}", doc))
                    .await;
            }

            self.documents.write().await.extend(documents);
        }

        Ok(InitializeResult {
            server_info: None,
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::INCREMENTAL,
                )),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![".".to_string()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "server initialized!")
            .await;
    }

    async fn completion(
        &self,
        completion_params: CompletionParams,
    ) -> Result<Option<CompletionResponse>> {
        self.client
            .log_message(
                MessageType::INFO,
                format!("completion request: {:?}", completion_params),
            )
            .await;

        let mut completions = Vec::new();

        for doc in self.documents.read().await.values() {
            for item in doc.items() {
                if let Item::Class(class) = item {
                    let mut completion = CompletionItem {
                        label: class.name(doc).to_string(),
                        kind: Some(CompletionItemKind::CLASS),
                        ..Default::default()
                    };

                    if let Some(super_type) = class.super_class(doc) {
                        completion.detail = Some(super_type.to_string());
                    }

                    completions.push(completion);
                }

                if let Item::Function(func) = item {
                    let mut completion = CompletionItem {
                        label: func.name(doc).to_string(),
                        kind: Some(CompletionItemKind::FUNCTION),
                        ..Default::default()
                    };

                    let signature = func.signature();
                    let parameters = signature.parameters(doc);
                    completion.detail = Some(format!(
                        "({}): {}",
                        parameters
                            .map(|(ty, name)| format!("{} {}", ty, name))
                            .collect::<Vec<_>>()
                            .join(", "),
                        signature.return_type(doc)
                    ));

                    completions.push(completion);
                }
            }
        }

        Ok(Some(CompletionResponse::Array(completions)))

        // Ok(Some(CompletionResponse::Array(
        //     self.documents
        //         .iter()
        //         .map(|document| {
        //             let mut completion =
        //                 CompletionItem::new_simple(class.clone(), "Class".to_string());
        //             completion.kind = Some(CompletionItemKind::CLASS);

        //             if let Some(docs) = class_docs {
        //                 completion.documentation =
        //                     Some(Documentation::MarkupContent(MarkupContent {
        //                         kind: tower_lsp_server::lsp_types::MarkupKind::Markdown,
        //                         value: doxygen_rs::transform(
        //                             &docs.join("").replace("\r\n", "\n\n"),
        //                         ),
        //                     }))
        //             }

        //             completion
        //         })
        //         .collect(),
        // )))
        // // error!("got a `textDocument/completion` request, but it is not implemented");
        // Err(Error::method_not_found())
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        self.client
            .log_message(MessageType::INFO, format!("DOCUMENT CHANGE: {:#?}", params))
            .await;

        let mut docs = self.documents.write().await;

        let path = PathBuf::from(params.text_document.uri.path().as_str());
        let Some(doc) = docs.get_mut(&DocumentLocation::FileSystem(path)) else {
            return;
        };

        for change in params.content_changes {
            let Some((start, end)) = change.range.map(|range| (range.start, range.end)) else {
                eprintln!("ignoring document change");
                continue;
            };

            let start_char_idx =
                doc.text.line_to_char(start.line as usize) + start.character as usize;
            let end_char_idx = doc.text.line_to_byte(end.line as usize) + end.character as usize;

            let start_byte_idx =
                doc.text.line_to_char(start.line as usize) + start.character as usize;
            let end_byte_idx = doc.text.line_to_byte(end.line as usize) + end.character as usize;

            // If the start and end position are the same, that means a character was inserted.
            // If the start and end are not the same, it means that some text was deleted
            let is_deletion = start_char_idx == end_char_idx;
            if is_deletion {
                doc.text.remove(start_char_idx..end_char_idx);
            }

            doc.text.insert(start_char_idx, &change.text);

            let new_end_byte = if is_deletion {
                end_byte_idx - start_byte_idx
            } else {
                end_byte_idx + change.text.len()
            };
            let new_end_line = doc.text.byte_to_line(new_end_byte);
            let new_end_line_start_byte = doc.text.line_to_byte(new_end_line);
            let new_end_col = new_end_byte - new_end_line_start_byte;

            let input_edit = InputEdit {
                start_byte: start_byte_idx,
                old_end_byte: end_byte_idx,
                new_end_byte,
                start_position: Point {
                    row: start.line as usize,
                    column: start.character as usize,
                },
                old_end_position: Point {
                    row: end.line as usize,
                    column: end.character as usize,
                },
                new_end_position: Point {
                    row: new_end_line,
                    column: new_end_col,
                },
            };

            self.client
                .log_message(MessageType::INFO, "Updating doc with: {input_edit:?}")
                .await;

            doc.notify_edit(&input_edit);
        }
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
