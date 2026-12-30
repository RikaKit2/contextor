//! Parser for OMP (oh-my-pi) Markdown chat dumps.
//!
//! Filters out system prompt sections, background event blocks, model thinking
//! blocks (`<thinking>`, `<think>`, `<thought>`), tool calls/results
//! (`### Tool Call:`, `### Tool Result:`), and trailing harness footnotes.

use crate::model::{OutputOptions, ProcessResult, ProcessStats, ResolvedFormat, Role};
use std::io::{self, BufRead, Cursor, Write};
use std::mem::take;

/// Known OMP system/metadata section prefixes (lowercased).
const SYSTEM_HEADER_PREFIXES: &[&str] = &[
    "## system prompt",
    "## configuration",
    "## functions",
    "## overview",
    "## conventions status",
    "## project decisions",
    "## user preferences",
    "## auto-learn",
    "## mcp tool routes",
    "## mcp server instructions",
    "## completed",
    "## still running",
    "## system notice",
];

/// Filtered OMP conversation message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub role: Role,
    pub header: String,
    pub timestamp_info: Option<String>,
    pub content: String,
}

/// Classification of a top-level Markdown heading in an OMP dump.
enum HeaderKind {
    Turn {
        role: Role,
        timestamp_info: Option<String>,
    },
    SystemOrEvent,
    Content,
}

/// Mutable state maintained while scanning an OMP dump line by line.
#[derive(Default)]
struct ParserState {
    messages: Vec<Message>,
    cur_role: Option<Role>,
    cur_header: String,
    cur_timestamp_info: Option<String>,
    cur_lines: Vec<String>,
    in_thinking: bool,
    in_tool_block: bool,
}

impl ParserState {
    fn flush(&mut self) {
        match self.cur_role.take() {
            Some(role) => {
                let joined = self.cur_lines.join("");
                let trimmed = joined.trim();
                match trimmed.is_empty() {
                    true => (),
                    false => self.messages.push(Message {
                        role,
                        header: take(&mut self.cur_header),
                        timestamp_info: self.cur_timestamp_info.take(),
                        content: trimmed.to_string(),
                    }),
                }
            }
            None => (),
        }
        self.cur_header.clear();
        self.cur_timestamp_info = None;
        self.cur_lines.clear();
    }

    fn start_turn(&mut self, role: Role, line: &str, timestamp_info: Option<String>) {
        self.flush();
        self.cur_role = Some(role);
        self.cur_header = line.to_string();
        self.cur_timestamp_info = timestamp_info;
        self.in_thinking = false;
        self.in_tool_block = false;
    }

    fn enter_system_section(&mut self) {
        self.flush();
        self.in_thinking = false;
        self.in_tool_block = false;
    }

    fn trim_trailing_separator(&mut self) {
        let mut keep_popping = true;
        while keep_popping {
            match self.cur_lines.last() {
                Some(last) => match last.trim() == "---" || last.trim().is_empty() {
                    true => {
                        let _ = self.cur_lines.pop();
                    }
                    false => keep_popping = false,
                },
                None => keep_popping = false,
            }
        }
    }

    fn push_line(&mut self, line: &str) {
        self.cur_lines.push(format!("{line}\n"));
    }

    fn process_line(&mut self, line: &str) {
        match classify_header(line) {
            HeaderKind::Turn {
                role,
                timestamp_info,
            } => self.start_turn(role, line, timestamp_info),
            HeaderKind::SystemOrEvent => self.enter_system_section(),
            HeaderKind::Content => self.process_body_line(line),
        }
    }

    fn process_body_line(&mut self, line: &str) {
        match self.cur_role {
            None => (),
            Some(Role::User) => self.push_line(line),
            Some(Role::Assistant) => self.process_assistant_line(line),
        }
    }

    fn process_assistant_line(&mut self, line: &str) {
        let trimmed = line.trim();
        match self.in_thinking {
            true => {
                self.in_thinking = !has_closing_thinking_tag(line);
            }
            false => match has_opening_thinking_tag(trimmed) {
                true => {
                    self.in_thinking = !has_closing_thinking_tag(trimmed);
                }
                false => self.process_visible_assistant_line(line),
            },
        }
    }

    fn process_visible_assistant_line(&mut self, line: &str) {
        match is_tool_header(line) {
            true => self.in_tool_block = true,
            false => match self.in_tool_block {
                true => (),
                false => match is_harness_footnote(line) {
                    true => self.trim_trailing_separator(),
                    false => self.push_line(line),
                },
            },
        }
    }
}

/// Checks whether a line looks like a turn header for `prefix` (`## User` / `## Assistant`).
fn parse_turn_suffix(line: &str, prefix: &str) -> Option<Option<String>> {
    let rest = line.strip_prefix(prefix)?;
    let valid_delimiter = rest.is_empty() || rest.starts_with(" · ") || rest.starts_with(':');
    match valid_delimiter {
        true => Some(rest.strip_prefix(" · ").map(str::to_string)),
        false => None,
    }
}

/// Classifies a line as a speaker turn header, system/event header, or regular body line.
fn classify_header(line: &str) -> HeaderKind {
    match parse_turn_suffix(line, "## User") {
        Some(timestamp_info) => HeaderKind::Turn {
            role: Role::User,
            timestamp_info,
        },
        None => match parse_turn_suffix(line, "## Assistant") {
            Some(timestamp_info) => HeaderKind::Turn {
                role: Role::Assistant,
                timestamp_info,
            },
            None => match line.starts_with("## ") && is_system_or_event_header(line) {
                true => HeaderKind::SystemOrEvent,
                false => HeaderKind::Content,
            },
        },
    }
}

/// Checks whether a `## ` line marks a system block or background event turn.
pub(crate) fn is_system_or_event_header(line: &str) -> bool {
    match line.contains(" · ") {
        true => true,
        false => {
            let lower = line.to_lowercase();
            SYSTEM_HEADER_PREFIXES
                .iter()
                .any(|prefix| lower.starts_with(prefix))
        }
    }
}

/// True when `line` starts an OMP tool call or result section.
fn is_tool_header(line: &str) -> bool {
    line.starts_with("### Tool Call:") || line.starts_with("### Tool Result:")
}

/// True when `line` is part of the trailing OMP LLM request footnote.
fn is_harness_footnote(line: &str) -> bool {
    line.starts_with("LLM request JSON:")
        || line.starts_with("This file persists on disk and may contain raw context/secrets")
}

fn has_opening_thinking_tag(trimmed: &str) -> bool {
    trimmed.starts_with("<thinking>")
        || trimmed.starts_with("<think>")
        || trimmed.starts_with("<thought>")
}

fn has_closing_thinking_tag(text: &str) -> bool {
    text.contains("</thinking>") || text.contains("</think>") || text.contains("</thought>")
}

/// Returns true when the text contains unmistakable OMP dump markers.
pub fn looks_like_omp_dump(content: &str) -> bool {
    content.lines().any(|line| {
        line.starts_with("## User · ")
            || line.starts_with("## Assistant · ")
            || line.starts_with("### Tool Call:")
            || line.starts_with("### Tool Result:")
            || line.starts_with("## System Prompt")
            || line.starts_with("## Configuration")
            || line.starts_with("LLM request JSON:")
    })
}

/// Parses an OMP chat dump from any `BufRead` source into filtered `Message`s.
pub fn parse_dump<R: BufRead>(reader: R) -> io::Result<Vec<Message>> {
    let mut state = ParserState::default();
    for line_res in reader.lines() {
        let line = line_res?;
        state.process_line(&line);
    }
    state.flush();
    Ok(state.messages)
}

/// Merges adjacent messages emitted by the same speaker.
fn merge_messages(messages: &[Message]) -> Vec<Message> {
    let mut merged: Vec<Message> = Vec::with_capacity(messages.len());
    for msg in messages {
        match merged.last_mut() {
            Some(last) => match last.role == msg.role {
                true => {
                    last.content.push_str("\n\n");
                    last.content.push_str(&msg.content);
                }
                false => merged.push(msg.clone()),
            },
            None => merged.push(msg.clone()),
        }
    }
    merged
}

/// Writes filtered OMP messages according to `options`.
pub fn write_filtered<W: Write>(
    writer: &mut W,
    messages: &[Message],
    options: &OutputOptions,
) -> io::Result<()> {
    match messages.is_empty() {
        true => Ok(()),
        false => write_non_empty(writer, messages, options),
    }
}

fn write_non_empty<W: Write>(
    writer: &mut W,
    messages: &[Message],
    options: &OutputOptions,
) -> io::Result<()> {
    let owned_merged: Vec<Message>;
    let slice: &[Message] = match options.merge_consecutive {
        true => {
            owned_merged = merge_messages(messages);
            &owned_merged
        }
        false => messages,
    };

    for (idx, msg) in slice.iter().enumerate() {
        match idx > 0 {
            true => writeln!(writer)?,
            false => (),
        }
        write_message_header(writer, msg, options)?;
        writeln!(writer, "{}", msg.content)?;
    }

    Ok(())
}

fn write_message_header<W: Write>(
    writer: &mut W,
    msg: &Message,
    options: &OutputOptions,
) -> io::Result<()> {
    match options.no_headers {
        true => Ok(()),
        false => {
            match options.strip_timestamps {
                true => writeln!(writer, "## {}", msg.role)?,
                false => writeln!(writer, "{}", msg.header)?,
            }
            writeln!(writer)
        }
    }
}

/// Computes turn counts for extracted OMP messages.
fn calculate_stats(messages: &[Message], merge_consecutive: bool) -> ProcessStats {
    let owned_merged: Vec<Message>;
    let counted: &[Message] = match merge_consecutive {
        true => {
            owned_merged = merge_messages(messages);
            &owned_merged
        }
        false => messages,
    };

    let mut user_turns = 0usize;
    let mut assistant_turns = 0usize;
    for msg in counted {
        match msg.role {
            Role::User => user_turns += 1,
            Role::Assistant => assistant_turns += 1,
        }
    }

    ProcessStats {
        format: ResolvedFormat::Omp,
        total_turns: counted.len(),
        user_turns,
        assistant_turns,
    }
}

/// Parses and renders an OMP chat dump string according to `options`.
pub fn extract_omp(content: &str, options: &OutputOptions) -> io::Result<ProcessResult> {
    let messages = parse_dump(Cursor::new(content))?;
    let stats = calculate_stats(&messages, options.merge_consecutive);
    let mut buf = Vec::with_capacity(content.len() / 2);
    write_filtered(&mut buf, &messages, options)?;
    let output =
        String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(ProcessResult { output, stats })
}
