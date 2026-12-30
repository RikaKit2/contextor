//! Converter for Google AI Studio exported JSON chat logs.
//!
//! Filters out internal reasoning (`isThought: true`), merges consecutive chunks
//! from the same speaker, preserves user attachments, and intentionally omits
//! grounding / web citation link lists to keep extracted context clean.

use crate::model::{OutputOptions, ProcessResult, ProcessStats, ResolvedFormat, Role};
use serde::Deserialize;
use std::fmt::Write as _;

/// Top-level container for Google AI Studio exported chats.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum StudioExport {
    Full(StudioExportData),
    DirectChunks(Vec<Chunk>),
}

impl StudioExport {
    /// Extracts all chunks regardless of export wrapper format.
    pub fn into_chunks(self) -> Vec<Chunk> {
        match self {
            StudioExport::Full(data) => data.into_chunks(),
            StudioExport::DirectChunks(chunks) => chunks,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StudioExportData {
    pub chunked_prompt: Option<ChunkedPrompt>,
    pub chunks: Option<Vec<Chunk>>,
}

impl StudioExportData {
    fn into_chunks(self) -> Vec<Chunk> {
        match self.chunked_prompt {
            Some(cp) => cp.chunks,
            None => self.chunks.unwrap_or_default(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkedPrompt {
    #[serde(default)]
    pub chunks: Vec<Chunk>,
}

/// Single chunk from a Google AI Studio export.
///
/// WHY: Grounding citation lists are intentionally omitted during deserialization
/// so network links never clutter the extracted Markdown context or spawn empty turns.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    #[serde(default)]
    pub role: Option<String>,
    pub text: Option<String>,
    #[serde(default)]
    pub is_thought: Option<bool>,
    pub youtube_video: Option<YouTubeVideo>,
    pub drive_document: Option<DriveItem>,
    pub drive_image: Option<DriveItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct YouTubeVideo {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveItem {
    pub id: String,
}

/// Cohesive dialogue turn assembled from consecutive same-role chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub role: Role,
    pub texts: Vec<String>,
    pub attachments: Vec<String>,
}

impl Turn {
    fn new(role: Role) -> Self {
        Self {
            role,
            texts: Vec::new(),
            attachments: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.texts.is_empty() && self.attachments.is_empty()
    }

    fn push_attachments(&mut self, chunk: &Chunk) {
        match &chunk.youtube_video {
            Some(yt) => self.attachments.push(format!(
                "[YouTube: https://www.youtube.com/watch?v={}]",
                yt.id
            )),
            None => (),
        }
        match &chunk.drive_document {
            Some(doc) => self.attachments.push(format!(
                "[Вложение: Документ Google Drive (id: {})]",
                doc.id
            )),
            None => (),
        }
        match &chunk.drive_image {
            Some(img) => self.attachments.push(format!(
                "[Вложение: Изображение Google Drive (id: {})]",
                img.id
            )),
            None => (),
        }
    }

    fn push_text(&mut self, text: Option<&str>) {
        match text {
            Some(raw) => {
                let trimmed = raw.trim();
                match trimmed.is_empty() {
                    true => (),
                    false => self.texts.push(trimmed.to_string()),
                }
            }
            None => (),
        }
    }
}

fn parse_role(role: Option<&str>) -> Role {
    let raw = role.unwrap_or("user");
    match raw.eq_ignore_ascii_case("model") {
        true => Role::Assistant,
        false => Role::User,
    }
}

fn flush_turn(turns: &mut Vec<Turn>, turn: Option<Turn>) {
    match turn {
        Some(prev) => match prev.is_empty() {
            true => (),
            false => turns.push(prev),
        },
        None => (),
    }
}

fn append_chunk(turns: &mut Vec<Turn>, current_turn: &mut Option<Turn>, chunk: &Chunk) {
    let role = parse_role(chunk.role.as_deref());
    let role_changed = current_turn.as_ref().map(|t| t.role) != Some(role);
    match role_changed {
        true => {
            flush_turn(turns, current_turn.take());
            *current_turn = Some(Turn::new(role));
        }
        false => (),
    }

    match current_turn.as_mut() {
        Some(turn) => {
            turn.push_attachments(chunk);
            turn.push_text(chunk.text.as_deref());
        }
        None => (),
    }
}

/// Groups raw chunks into dialogue turns, skipping reasoning/thought chunks.
pub fn group_chunks_into_turns(chunks: Vec<Chunk>) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    let mut current_turn: Option<Turn> = None;

    for chunk in &chunks {
        match chunk.is_thought {
            Some(true) => (),
            _ => append_chunk(&mut turns, &mut current_turn, chunk),
        }
    }

    flush_turn(&mut turns, current_turn);
    turns
}

fn calculate_stats(turns: &[Turn]) -> ProcessStats {
    let mut user_turns = 0usize;
    let mut assistant_turns = 0usize;
    for turn in turns {
        match turn.role {
            Role::User => user_turns += 1,
            Role::Assistant => assistant_turns += 1,
        }
    }

    ProcessStats {
        format: ResolvedFormat::AiStudio,
        total_turns: turns.len(),
        user_turns,
        assistant_turns,
    }
}

fn render_turn_body(output: &mut String, turn: &Turn) {
    for att in &turn.attachments {
        let _ = writeln!(output, "*{att}*\n");
    }
    for text in &turn.texts {
        let _ = writeln!(output, "{text}\n");
    }
}

fn render_turn_with_header(output: &mut String, turn: &Turn) {
    match turn.role {
        Role::User => output.push_str("## 👤 Пользователь\n\n"),
        Role::Assistant => output.push_str("## 🤖 Агент\n\n"),
    }
    render_turn_body(output, turn);
    output.push_str("---\n\n");
}

/// Renders Google AI Studio dialogue turns into clean Markdown without web link lists.
pub fn render_markdown(turns: &[Turn], no_headers: bool) -> String {
    let mut output = String::with_capacity(turns.len() * 512);
    for turn in turns {
        match no_headers {
            true => render_turn_body(&mut output, turn),
            false => render_turn_with_header(&mut output, turn),
        }
    }
    output
}

/// Converts a parsed `StudioExport` into structured Markdown text and statistics.
pub fn export_to_markdown(export: StudioExport, options: &OutputOptions) -> ProcessResult {
    let turns = group_chunks_into_turns(export.into_chunks());
    let stats = calculate_stats(&turns);
    let output = render_markdown(&turns, options.no_headers);
    ProcessResult { output, stats }
}

/// Parses Google AI Studio JSON and extracts clean Markdown without grounding links.
pub fn extract_ai_studio(
    json: &str,
    options: &OutputOptions,
) -> Result<ProcessResult, serde_json::Error> {
    let export: StudioExport = serde_json::from_str(json)?;
    Ok(export_to_markdown(export, options))
}
