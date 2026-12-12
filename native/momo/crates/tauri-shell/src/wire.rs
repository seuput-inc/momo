use serde_json::Value;
/// A desktop invoke may settle once the shell admitted this push or finished reading this core's stdout.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct AfterPush {
    pub generation: u64,
    pub pushed: u64,
}

impl AfterPush {
    pub fn read(value: &Value) -> Option<Self> {
        Some(Self {
            generation: value["generation"].as_u64()?,
            pushed: value["pushed"].as_u64()?,
        })
    }
}

#[derive(Debug, PartialEq, Clone)]
pub struct WireError {
    pub code: String,
    pub message: String,
    /// Desktop push the shell must admit before rejecting an ipc.invoke.
    pub after: Option<AfterPush>,
}

impl WireError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            after: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid", message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new("unsupported", message)
    }
}
