//! Unified context extractor for Markdown transcripts, OMP chat dumps,
//! and Google AI Studio exported JSON conversations.

pub mod ai_studio;
pub mod markdown;
pub mod model;
pub mod omp;

pub use ai_studio::extract_ai_studio;
pub use markdown::{strip_tool_blocks, strip_tool_blocks_with_stats};
pub use model::{
    ContextorError, InputFormat, OutputOptions, ProcessResult, ProcessStats, ResolvedFormat, Role,
};
pub use omp::{Message, extract_omp, looks_like_omp_dump, parse_dump, write_filtered};

use std::ffi::OsStr;
use std::path::Path;

/// Detects whether a file path carries a `.json` extension.
fn has_json_extension(path: Option<&Path>) -> bool {
    path.and_then(Path::extension)
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

/// Detects whether text starts like a JSON object or array.
fn looks_like_json(content: &str) -> bool {
    content
        .trim_start()
        .chars()
        .next()
        .is_some_and(|ch| ch == '{' || ch == '[')
}

/// Detects the conversation format from optional file path and raw content.
pub fn detect_format(content: &str, path: Option<&Path>) -> ResolvedFormat {
    match has_json_extension(path) || looks_like_json(content) {
        true => ResolvedFormat::AiStudio,
        false => match looks_like_omp_dump(content) {
            true => ResolvedFormat::Omp,
            false => ResolvedFormat::Markdown,
        },
    }
}

/// Resolves an `InputFormat` option into a concrete `ResolvedFormat`.
pub fn resolve_format(
    requested: InputFormat,
    content: &str,
    path: Option<&Path>,
) -> ResolvedFormat {
    match requested {
        InputFormat::Auto => detect_format(content, path),
        InputFormat::Markdown => ResolvedFormat::Markdown,
        InputFormat::Omp => ResolvedFormat::Omp,
        InputFormat::AiStudio => ResolvedFormat::AiStudio,
    }
}

/// Extracts clean conversation context using auto-detection or an explicit format.
pub fn process_content(
    content: &str,
    path: Option<&Path>,
    options: &OutputOptions,
) -> Result<ProcessResult, ContextorError> {
    match resolve_format(options.format, content, path) {
        ResolvedFormat::Markdown => Ok(strip_tool_blocks_with_stats(content)),
        ResolvedFormat::Omp => extract_omp(content, options).map_err(ContextorError::Io),
        ResolvedFormat::AiStudio => {
            extract_ai_studio(content, options).map_err(ContextorError::InvalidAiStudioJson)
        }
    }
}
