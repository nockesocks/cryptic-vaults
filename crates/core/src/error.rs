//! Errors: words for the user kept apart from technical detail.

use std::fmt;

/// An operation failed. `user` is shown as is; `detail` (a tool's stderr tail, an OS error) goes to the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpError {
    pub user: String,
    pub detail: String,
}

impl OpError {
    pub fn new(user: impl Into<String>) -> Self {
        OpError {
            user: user.into(),
            detail: String::new(),
        }
    }

    pub fn with_detail(user: impl Into<String>, detail: impl Into<String>) -> Self {
        OpError {
            user: user.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.user)
    }
}

impl std::error::Error for OpError {}

/// How a task ends when it does not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskError {
    Op(OpError),
    /// The passphrase was wrong; the text is what to tell the user. The form can be retried.
    WrongPassphrase(String),
    Cancelled,
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskError::Op(e) => e.fmt(f),
            TaskError::WrongPassphrase(text) => f.write_str(text),
            TaskError::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for TaskError {}

impl From<OpError> for TaskError {
    fn from(e: OpError) -> Self {
        TaskError::Op(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod op_error {
        use super::*;

        #[test]
        fn new_has_empty_detail() {
            // Arrange / Act
            let e = OpError::new("boom");
            // Assert
            assert_eq!((e.user.as_str(), e.detail.as_str()), ("boom", ""));
        }

        #[test]
        fn display_shows_user_text_only() {
            // Arrange
            let e = OpError::with_detail("mount failed (exit 32)", "target is busy");
            // Act
            let text = e.to_string();
            // Assert
            assert_eq!(text, "mount failed (exit 32)");
        }
    }

    mod task_error {
        use super::*;

        #[test]
        fn display_covers_every_variant() {
            // Arrange
            let all = [
                TaskError::from(OpError::new("bad")),
                TaskError::WrongPassphrase("wrong".into()),
                TaskError::Cancelled,
            ];
            // Act
            let texts: Vec<String> = all.iter().map(|e| e.to_string()).collect();
            // Assert
            assert_eq!(texts, ["bad", "wrong", "cancelled"]);
        }
    }
}
