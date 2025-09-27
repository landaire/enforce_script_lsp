use tower_lsp_server::jsonrpc::{Error, Result};
use tower_lsp_server::lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    Documentation, InitializeParams, InitializeResult, InitializedParams, MarkupContent,
    MessageType, ServerCapabilities,
};
use tower_lsp_server::{Client, LanguageServer, LspService, Server};

#[derive(Debug)]
pub struct Backend {
    client: Client,
    classes: Vec<(String, Option<Vec<String>>)>,
}

impl Backend {
    pub fn new(client: Client, classes: Vec<(String, Option<Vec<String>>)>) -> Self {
        Backend { client, classes }
    }
}

impl LanguageServer for Backend {
    async fn initialize(&self, _: InitializeParams) -> Result<InitializeResult> {
        Ok(InitializeResult {
            server_info: None,
            capabilities: ServerCapabilities {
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

        Ok(Some(CompletionResponse::Array(
            self.classes
                .iter()
                .map(|(class, class_docs)| {
                    let mut completion =
                        CompletionItem::new_simple(class.clone(), "Class".to_string());
                    completion.kind = Some(CompletionItemKind::CLASS);

                    if let Some(docs) = class_docs {
                        completion.documentation =
                            Some(Documentation::MarkupContent(MarkupContent {
                                kind: tower_lsp_server::lsp_types::MarkupKind::Markdown,
                                value: doxygen_rs::transform(
                                    &docs.join("").replace("\r\n", "\n\n"),
                                ),
                            }))
                    }

                    completion
                })
                .collect(),
        )))
        // // error!("got a `textDocument/completion` request, but it is not implemented");
        // Err(Error::method_not_found())
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}
