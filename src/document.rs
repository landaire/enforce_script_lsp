use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Weak},
};

use ropey::{Rope, RopeSlice};
use tower_lsp_server::lsp_types::{
    CompletionItem, CompletionItemKind, MarkupContent, request::Completion,
};
use tree_sitter::{InputEdit, Node, Parser, Tree};

use crate::tree_sitter_enforce;

#[derive(Debug)]
pub enum Item {
    Class(Arc<Class>),
    Function(Arc<Function>),
    Doc(Arc<Documentation>),
}

#[derive(Debug)]
pub struct Documentation {
    text: String,
}

impl Documentation {
    pub fn from_node(node: Node<'_>, text: &Rope) -> Self {
        Self {
            text: text.byte_slice(node.byte_range()).to_string(),
        }
    }

    pub fn without_doc_marker(&self) -> &str {
        self.text[3..].trim()
    }
}

#[derive(Debug)]
pub struct Class {
    name: String,
    super_class: Option<String>,
    methods: HashMap<String, Arc<Function>>,
    documentation: Vec<Documentation>,
    range: Range<usize>,
}

impl Class {
    pub fn from_node(node: Node<'_>, text: &Rope) -> Option<Self> {
        let typename = node.child_by_field_name("typename")?;
        let super_class = node
            .child_by_field_name("superclass")
            .map(|node| node.byte_range());

        let children = if let Some(body) = node.child_by_field_name("body") {
            items_from_tree(body, text)
        } else {
            Vec::new()
        };

        Some(Class {
            name: text.byte_slice(typename.byte_range()).to_string(),
            super_class: super_class.map(|range| text.byte_slice(range).to_string()),
            methods: HashMap::from_iter(children.iter().filter_map(|item| {
                if let Item::Function(func) = item {
                    Some((func.name.clone(), Arc::clone(func)))
                } else {
                    None
                }
            })),
            range: node.byte_range(),
            documentation: Vec::new(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn super_class(&self) -> Option<&str> {
        self.super_class.as_deref()
    }

    pub fn docs(&self) -> &[Documentation] {
        &self.documentation
    }

    pub fn make_member_completions(&self, completions: &mut Vec<CompletionItem>) {
        for item in self.methods.values() {
            completions.push(item.make_completion());
        }
    }

    pub fn make_completion(&self) -> CompletionItem {
        let mut completion = CompletionItem {
            label: self.name().to_string(),
            kind: Some(CompletionItemKind::CLASS),
            ..Default::default()
        };

        if let Some(super_type) = self.super_class() {
            completion.detail = Some(super_type.to_string());
        }

        let docs = self.docs();

        if !docs.is_empty() {
            completion.documentation = Some(
                tower_lsp_server::lsp_types::Documentation::MarkupContent(MarkupContent {
                    kind: tower_lsp_server::lsp_types::MarkupKind::Markdown,
                    value: doxygen_rs::transform(
                        &docs
                            .iter()
                            .map(|doc| doc.without_doc_marker())
                            .collect::<Vec<_>>()
                            .join("")
                            .replace("\r\n", "\n\n"),
                    ),
                }),
            )
        }

        completion
    }
}

#[derive(Debug)]
pub struct Signature {
    return_ty: String,
    parameters: Vec<(String, String)>,
}

impl Signature {
    pub fn return_type(&self) -> &str {
        &self.return_ty
    }

    pub fn parameters(&self) -> &[(String, String)] {
        self.parameters.as_slice()
    }
}

#[derive(Debug)]
pub struct Function {
    name: String,
    signature: Signature,
    documentation: Vec<Documentation>,
    parent: Option<Weak<Class>>,
    range: Range<usize>,
}

impl Function {
    pub fn from_node(node: Node<'_>, text: &Rope) -> Option<Self> {
        let return_type = node.child_by_field_name("return_type")?;
        let name = node.child_by_field_name("name")?;

        let mut parameters = Vec::new();
        for i in 0..node.child_count() {
            let Some(child) = node.child(i) else {
                break;
            };

            match child.grammar_name() {
                "formal_parameters" => {
                    parameters.reserve(child.child_count());
                    for j in 0..child.child_count() {
                        let Some(parameter) = child.child(j) else {
                            break;
                        };

                        let Some(ty) = parameter.child_by_field_name("type") else {
                            continue;
                        };
                        let Some(name) = parameter.child_by_field_name("name") else {
                            continue;
                        };

                        parameters.push((ty.byte_range(), name.byte_range()));
                    }
                }
                _ => {
                    continue;
                }
            }
        }

        Some(Function {
            name: text.byte_slice(name.byte_range()).to_string(),
            signature: Signature {
                return_ty: text.byte_slice(return_type.byte_range()).to_string(),
                parameters: parameters
                    .into_iter()
                    .map(|(ty, name)| {
                        (
                            text.byte_slice(ty).to_string(),
                            text.byte_slice(name).to_string(),
                        )
                    })
                    .collect(),
            },
            documentation: Vec::new(),
            parent: None,
            range: node.byte_range(),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    pub fn make_completion(&self) -> CompletionItem {
        let mut completion = CompletionItem {
            label: self.name().to_string(),
            kind: Some(CompletionItemKind::FUNCTION),
            ..Default::default()
        };

        let signature = self.signature();
        let parameters = signature.parameters();
        completion.detail = Some(format!(
            "({}): {}",
            parameters
                .iter()
                .map(|(ty, name)| format!("{} {}", ty, name))
                .collect::<Vec<_>>()
                .join(", "),
            signature.return_type()
        ));

        completion
    }
}

#[derive(Debug)]
pub struct Document {
    pub text: Rope,
    pub tree: Tree,
    items: Vec<Item>,
}

fn items_from_tree(root: Node<'_>, text: &Rope) -> Vec<Item> {
    let mut items = Vec::new();
    let mut doc_lines = Vec::new();
    for i in 0..root.child_count() {
        let Some(child) = root.child(i) else {
            continue;
        };

        match child.grammar_name() {
            "decl_class" => {
                if let Some(mut class) = Class::from_node(child, text) {
                    class.documentation = doc_lines
                        .drain(..)
                        .map(|doc| Documentation::from_node(doc, text))
                        .collect();

                    items.push(Item::Class(Arc::new(class)));
                }
            }
            "decl_method" => {
                if let Some(mut function) = Function::from_node(child, text) {
                    function.documentation = doc_lines
                        .drain(..)
                        .map(|doc| Documentation::from_node(doc, text))
                        .collect();

                    items.push(Item::Function(Arc::new(function)));
                }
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

    items
}

impl Document {
    pub fn from_str(text: &str) -> Option<Document> {
        // Get the language
        let language = unsafe { tree_sitter_enforce() };

        // Create parser
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .expect("failed to set language");

        let tree = parser.parse(text, None).unwrap();
        let text = Rope::from_str(text);

        Some(Document {
            items: items_from_tree(tree.root_node(), &text),
            text,
            tree,
        })
    }

    pub fn set_text(&mut self, text: String) {
        *self = Self::from_str(&text).expect("failed to update document text");
    }

    pub fn notify_edit(&mut self, edit: &InputEdit) {
        // Get the language
        let language = unsafe { tree_sitter_enforce() };

        // Create parser
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .expect("failed to set language");

        self.tree.edit(edit);

        let new_tree = parser
            .parse_with_options(
                &mut |byte_offset, _point_position| {
                    if byte_offset == self.text.len_bytes() {
                        &[]
                    } else {
                        let (chunk, chunk_byte_idx, _chunk_char_idx, _chunk_line_idx) =
                            self.text.chunk_at_byte(byte_offset);

                        &chunk.as_bytes()[(byte_offset - chunk_byte_idx)..]
                    }
                },
                Some(&self.tree),
                None,
            )
            .expect("failed to get new tree");

        self.tree = new_tree;
        self.items = items_from_tree(self.tree.root_node(), &self.text);
    }

    pub fn items(&self) -> &[Item] {
        self.items.as_slice()
    }
}
