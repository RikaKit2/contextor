use std::fmt;
use std::path::PathBuf;
use thiserror::Error;

/// User-selected input format mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    /// Detect format from file extension and content.
    #[default]
    Auto,
    /// Classic Markdown transcript (`## Assistant` / `## User`, `**Tool Call:**`, `<thinking>`).
    Markdown,
    /// OMP (oh-my-pi) Markdown chat dump (`## User · <ts>`, `### Tool Call:`, system sections).
    Omp,
    /// Google AI Studio exported JSON chat (grounding web links omitted).
    AiStudio,
}

/// Concrete format resolved after auto-detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedFormat {
    Markdown,
    Omp,
    AiStudio,
}

impl fmt::Display for ResolvedFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResolvedFormat::Markdown => write!(f, "markdown"),
            ResolvedFormat::Omp => write!(f, "omp"),
            ResolvedFormat::AiStudio => write!(f, "ai-studio"),
        }
    }
}

/// Normalized speaker role across chat formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Role::User => write!(f, "User"),
            Role::Assistant => write!(f, "Assistant"),
        }
    }
}

/// Formatting options applied when rendering extracted turns.
#[derive(Debug, Default, Clone, Copy)]
pub struct OutputOptions {
    pub format: InputFormat,
    pub strip_timestamps: bool,
    pub merge_consecutive: bool,
    pub no_headers: bool,
}

/// Summary statistics for a processed conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessStats {
    pub format: ResolvedFormat,
    pub total_turns: usize,
    pub user_turns: usize,
    pub assistant_turns: usize,
}

/// Output text together with extraction statistics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessResult {
    pub output: String,
    pub stats: ProcessStats,
}

/// Library-level errors returned by context extraction pipelines.
#[derive(Debug, Error)]
pub enum ContextorError {
    #[error("failed to parse Google AI Studio JSON: {0}")]
    InvalidAiStudioJson(#[from] serde_json::Error),

    #[error("input path cannot be empty")]
    EmptyPath,

    #[error("file not found: {}", .0.display())]
    FileNotFound(PathBuf),

    #[error("path is not a regular file: {}", .0.display())]
    NotAFile(PathBuf),

    #[error("unsupported file extension (expected .md, .markdown, or .json): {}", .0.display())]
    InvalidExtension(PathBuf),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
