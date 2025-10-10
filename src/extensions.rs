use std::path::PathBuf;

use tower_lsp_server::lsp_types::Uri;

use crate::lang_server::DocumentLocation;

pub trait UriExt {
    fn to_document_location(&self) -> Option<DocumentLocation>;
}

impl UriExt for Uri {
    fn to_document_location(&self) -> Option<DocumentLocation> {
        self.scheme().and_then(|scheme| {
            if scheme.as_str() == "file" {
                Some(DocumentLocation::FileSystem(PathBuf::from(
                    self.path().as_str(),
                )))
            } else {
                None
            }
        })
    }
}
