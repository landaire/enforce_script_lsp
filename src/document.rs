use std::{ops::Range, sync::Arc};

use ropey::{Rope, RopeSlice};
use tree_sitter::{InputEdit, Node, Parser, Tree};

use crate::tree_sitter_enforce;

pub enum Item {
    Class(Class),
    Function(Function),
    Doc(Documentation),
}

pub struct Documentation {
    range: Range<usize>,
}

impl Documentation {
    fn without_doc_marker<'a>(&self, source: &'a str) -> &'a str {
        source[self.range.clone()][3..].trim()
    }
}

pub struct Class {
    name: Range<usize>,
    super_class: Option<Range<usize>>,
    methods: Vec<Arc<Function>>,
    range: Range<usize>,
}

impl Class {
    pub fn from_node(node: Node<'_>) -> Option<Self> {
        let typename = node.child_by_field_name("typename")?;
        let super_class = node
            .child_by_field_name("superclass")
            .map(|node| node.byte_range());

        let mut methods = Vec::new();

        for i in 0..node.child_count() {
            let Some(child) = node.child(i) else {
                break;
            };

            match child.grammar_name() {
                "decl_method" => {
                    if let Some(function) = Function::from_node(child) {
                        methods.push(Arc::new(function));
                    }
                }
                _ => {
                    continue;
                }
            }
        }

        Some(Class {
            name: typename.byte_range(),
            super_class,
            methods,
            range: node.byte_range(),
        })
    }

    pub fn name<'doc>(&self, doc: &'doc Document) -> RopeSlice<'doc> {
        doc.text.slice(self.name.clone())
    }

    pub fn super_class<'doc>(&self, doc: &'doc Document) -> Option<RopeSlice<'doc>> {
        self.super_class.clone().map(|range| doc.text.slice(range))
    }
}

pub struct Signature {
    return_ty: Range<usize>,
    parameters: Vec<(Range<usize>, Range<usize>)>,
}

impl Signature {
    pub fn return_type<'doc>(&self, doc: &'doc Document) -> RopeSlice<'doc> {
        doc.text.slice(self.return_ty.clone())
    }

    pub fn parameters<'doc>(
        &self,
        doc: &'doc Document,
    ) -> impl Iterator<Item = (RopeSlice<'doc>, RopeSlice<'doc>)> {
        self.parameters
            .iter()
            .map(|(ty, name)| (doc.text.slice(ty.clone()), doc.text.slice(name.clone())))
    }
}

pub struct Function {
    name: Range<usize>,
    signature: Signature,
    range: Range<usize>,
}

impl Function {
    pub fn from_node(node: Node<'_>) -> Option<Self> {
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
            name: name.byte_range(),
            signature: Signature {
                return_ty: return_type.byte_range(),
                parameters,
            },
            range: node.byte_range(),
        })
    }

    pub fn name<'doc>(&self, doc: &'doc Document) -> RopeSlice<'doc> {
        doc.text.slice(self.name.clone())
    }

    pub fn signature(&self) -> &Signature {
        &self.signature
    }
}

pub struct Document {
    pub text: Rope,
    tree: Tree,
    items: Vec<Item>,
}

fn items_from_tree(tree: &Tree) -> Vec<Item> {
    let root = tree.root_node();
    let mut items = Vec::new();
    // let mut doc_lines = Vec::new();
    for i in 0..root.child_count() {
        let Some(child) = root.child(i) else {
            continue;
        };

        match child.grammar_name() {
            "decl_class" => {
                if let Some(class) = Class::from_node(child) {
                    items.push(Item::Class(class));
                }
            }
            "decl_method" => {
                if let Some(function) = Function::from_node(child) {
                    items.push(Item::Function(function));
                }
            }
            "doc_line" => {
                // doc_lines.push(child);
            }
            _ => {
                // doc_lines.clear();
                continue;
            }
        }
    }

    items
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum EditKind {
    Deletion,
    Insertion(usize),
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

        Some(Document {
            text: Rope::from_str(text),
            items: items_from_tree(&tree),
            tree,
        })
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
        parser.parse_with_options(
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
        );
    }

    pub fn items(&self) -> &[Item] {
        self.items.as_slice()
    }
}
