#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Application(#[from] ApplicationError),
    #[error(transparent)]
    MeshControl(#[from] crate::mesh::client::ControlError),
    #[error(transparent)]
    Mesh(#[from] crate::mesh::failure::FailureError),
    #[error(transparent)]
    Porter(#[from] crate::nlp::porter::Error),
    #[error(transparent)]
    Sql(#[from] libsql::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
    #[error(
        "store schema {found} is incompatible with this binary (supports {supported}); use a matching or newer binary"
    )]
    Schema { found: usize, supported: usize },
}
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn display_record_id(id: String) -> Result<String> {
    if !id.chars().any(char::is_control) {
        return Ok(id);
    }
    // JSON leaves DEL and C1 controls unescaped. Keep the quoted ID safe
    // to print and round-trippable as a JSON string.
    let mut quoted = String::new();
    for ch in serde_json::to_string(&id)?.chars() {
        if ch.is_control() {
            quoted.push_str(&format!("\\u{:04x}", ch as u32));
        } else {
            quoted.push(ch);
        }
    }
    Ok(quoted)
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum ErrorCode {
    Invalid,
    Io,
    Store,
    Schema,
    Annotation,
    Mesh(crate::mesh::failure::Kind),
}
#[derive(Debug, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[error("{message}")]
pub struct ApplicationError {
    pub code: ErrorCode,
    pub diagnostics: Vec<String>,
    pub message: String,
    pub mutation_may_have_committed: bool,
}
impl ApplicationError {
    pub fn new(error: Error, mutating: bool) -> Self {
        let code = match error {
            Error::Invalid(_) | Error::Json(_) => ErrorCode::Invalid,
            Error::Io(_) => ErrorCode::Io,
            Error::Sql(_) => ErrorCode::Store,
            Error::Schema { .. } => ErrorCode::Schema,
            Error::Porter(_) => ErrorCode::Annotation,
            Error::MeshControl(_) => ErrorCode::Mesh(crate::mesh::failure::Kind::of(&error)),
            Error::Mesh(ref error) => ErrorCode::Mesh(error.kind),
            Error::Application(error) => return error,
        };
        Self {
            diagnostics: Vec::new(),
            code,
            message: error.to_string(),
            mutation_may_have_committed: mutating,
        }
    }
}
