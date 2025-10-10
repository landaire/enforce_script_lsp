use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tokio::sync::RwLock;
use tower_lsp_server::jsonrpc::{Error, Result};
use tower_lsp_server::lsp_types::request::Completion;
use tower_lsp_server::lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    DidChangeTextDocumentParams, DidOpenTextDocumentParams, Documentation, InitializeParams,
    InitializeResult, InitializedParams, MarkupContent, MessageType, ServerCapabilities,
    TextDocumentSyncCapability, TextDocumentSyncKind, Uri,
};
use tower_lsp_server::{Client, LanguageServer, LspService, Server};
use tree_sitter::{InputEdit, Node, Point};
use walkdir::WalkDir;

use crate::document::{Document, Item};
use crate::extensions::UriExt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
enum CompletionKind {
    Type,
    #[default]
    TypeOrFunction,
    Variable,
    ClassMember(String),
}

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

async fn resolve_completion_kind(
    client: &Client,
    document: &Document,
    node: Node<'_>,
    offset: usize,
    trigger_char: Option<&str>,
) -> CompletionKind {
    client
        .log_message(
            MessageType::INFO,
            format!("resolving completion kind for: {node:?}"),
        )
        .await;

    // If completion was triggered with a period key press, that means that this is looking for
    // a function invocation or member variable
    let completion_ident = if let Some(".") = trigger_char {
        let completion_ident = document
            .text
            .byte_slice(node.byte_range().start..(offset - 1));
        client
            .log_message(
                MessageType::INFO,
                format!("completion ident: {completion_ident}"),
            )
            .await;

        Some(completion_ident)
    } else {
        None
    };

    match node.grammar_name() {
        "member_access" => {
            if let Some(ident) = completion_ident {
                CompletionKind::ClassMember(ident.to_string())
            } else {
                CompletionKind::default()
            }
        }
        "identifier" => {
            // If completion was triggered with a period key press, that means that this is looking for
            // a function invocation or member variable
            if let Some(".") = trigger_char {
                let completion_ident = document.text.byte_slice(node.byte_range());
                client
                    .log_message(
                        MessageType::INFO,
                        format!("completion ident: {completion_ident}"),
                    )
                    .await;
            }

            let Some(parent) = node.parent() else {
                return CompletionKind::default();
            };

            Box::pin(resolve_completion_kind(
                client,
                document,
                parent,
                offset,
                trigger_char,
            ))
            .await
        }
        _ => CompletionKind::default(),
    }
}

impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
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

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let Some(doc_location) = params.text_document.uri.to_document_location() else {
            return;
        };

        let mut documents = self.documents.write().await;
        let Some(doc) = documents.get_mut(&doc_location) else {
            self.client
                .log_message(MessageType::INFO, "didn't have document loaded for {uri:?}")
                .await;

            return;
        };

        doc.set_text(params.text_document.text);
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

        let docs = self.documents.read().await;

        let mut completion_kind = CompletionKind::TypeOrFunction;

        let uri = completion_params.text_document_position.text_document.uri;
        if let Some(doc_location) = uri.to_document_location() {
            // Try seeing if we can resolve the doc
            let doc = docs.get(&doc_location);

            if let Some(doc) = doc {
                let lsp_completion_position = completion_params.text_document_position.position;
                let position = doc.text.line_to_byte(lsp_completion_position.line as usize)
                    + lsp_completion_position.character as usize;

                if let Some(node) = doc
                    .tree
                    .root_node()
                    .descendant_for_byte_range(position, position)
                {
                    completion_kind = resolve_completion_kind(
                        &self.client,
                        doc,
                        node,
                        position,
                        completion_params
                            .context
                            .as_ref()
                            .and_then(|c| c.trigger_character.as_deref()),
                    )
                    .await;
                    self.client
                        .log_message(MessageType::INFO, format!("{completion_kind:?}"))
                        .await;
                }
            }
        }

        let mut completions = Vec::new();

        'doc_loop: for doc in docs.values() {
            for item in doc.items() {
                match completion_kind {
                    CompletionKind::Type => {
                        if let Item::Class(class) = item {
                            completions.push(class.make_completion())
                        }
                    }
                    CompletionKind::TypeOrFunction => match item {
                        Item::Class(class) => completions.push(class.make_completion()),
                        Item::Function(func) => completions.push(func.make_completion()),
                        _ => {}
                    },
                    CompletionKind::Variable => todo!(),
                    CompletionKind::ClassMember(ref class_name) => {
                        if let Item::Class(class) = item
                            && class.name() == class_name
                        {
                            self.client
                                .log_message(
                                    MessageType::INFO,
                                    format!("Got a class match! {:?}", class),
                                )
                                .await;
                            class.make_member_completions(&mut completions);
                            break 'doc_loop;
                        }
                    }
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

        //             completion
        //         })
        //         .collect(),
        // )))
        // // error!("got a `textDocument/completion` request, but it is not implemented");
        // Err(Error::method_not_found())
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let mut docs = self.documents.write().await;

        let path = PathBuf::from(params.text_document.uri.path().as_str());
        let Some(doc) = docs.get_mut(&DocumentLocation::FileSystem(path)) else {
            return;
        };
        self.client
            .log_message(MessageType::INFO, format!("{:?}", params))
            .await;

        for change in params.content_changes {
            let Some((start, end)) = change.range.map(|range| (range.start, range.end)) else {
                self.client
                    .log_message(MessageType::ERROR, "ignoring change as it has no range.")
                    .await;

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
            let is_deletion = start_char_idx != end_char_idx;
            if is_deletion {
                doc.text.remove(start_char_idx..end_char_idx);
            }

            self.client
                .log_message(
                    MessageType::INFO,
                    format!("Inserting text {:?} at {start_char_idx}", change.text),
                )
                .await;
            doc.text.insert(start_char_idx, &change.text);

            let deletion_len = end_byte_idx - start_byte_idx;
            let new_end_byte = end_byte_idx - deletion_len + change.text.len();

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
                .log_message(
                    MessageType::INFO,
                    format!("Updating doc with: {input_edit:?}"),
                )
                .await;

            doc.notify_edit(&input_edit);

            self.client
                .log_message(MessageType::INFO, format!("{:?}", doc.text.slice(..100)))
                .await;
        }
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
