//! Markdown parser that strips "tool" and "thinking" blocks from conversation transcripts.
//!
//! A transcript is a sequence of speaker turns delimited by `## Assistant`
//! and `## User` headings. Inside a turn the assistant may emit scratch
//! material — `<thinking>…</thinking>` reasoning and `**Tool Call:**` invocations
//! (with their results). We remove these scratch blocks and keep everything else:
//! the assistant's prose and the user's own words.
//!
//! Removal stops at the next speaker heading (`## Assistant` / `## User`),
//! so a tool or thinking block can never leak across a turn boundary.
//!
//! ```text
//! ## Assistant
//! <thinking>…</thinking>            <- removed (entire block)
//! here is my real answer           <- kept
//! **Tool Call:** Read `x`          <- removed (entire block)
//! Status: Completed
//! ## User
//! ```

/// A detected speaker heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaker {
    Assistant,
    User,
}

impl Speaker {
    /// Returns the speaker for a `## Heading` line, if it is one we track.
    ///
    /// The heading may carry trailing decorations (e.g.
    /// `## Assistant <- КОНЕЦ ВЫРЕЗАНИЯ`); we match on the first word only.
    fn from_heading(line: &str) -> Option<Speaker> {
        let rest = line.strip_prefix("##")?.trim_start();
        let first_word = rest.split_whitespace().next().unwrap_or("");
        match first_word {
            w if w.eq_ignore_ascii_case("Assistant") => Some(Speaker::Assistant),
            w if w.eq_ignore_ascii_case("User") => Some(Speaker::User),
            _ => None,
        }
    }
}

/// Kind of thinking tag boundary to search for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Open,
    Close,
}

impl TagKind {
    fn prefixes(self) -> [&'static str; 3] {
        match self {
            TagKind::Open => ["<thinking", "<think", "<thought"],
            TagKind::Close => ["</thinking", "</think", "</thought"],
        }
    }

    fn is_delimiter(self, ch: char) -> bool {
        match self {
            TagKind::Open => ch.is_whitespace() || ch == '/',
            TagKind::Close => ch.is_whitespace(),
        }
    }
}

/// True for a line that opens a tool block we want to strip.
///
/// Recognized opening marker is a tool-call line:
/// `**Tool Call` / `**Tool Calls` (the assistant invoking an external tool).
fn is_tool_block_start(line: &str) -> bool {
    line.trim_start().starts_with("**Tool Call")
}

/// Parses the closing `>` of a thinking tag starting right after its prefix.
fn parse_tag_end(s: &str, after_tag_name: usize, kind: TagKind) -> Option<usize> {
    let rest = s.get(after_tag_name..)?;
    match rest.chars().next()? {
        '>' => Some(after_tag_name + 1),
        ch if kind.is_delimiter(ch) => rest.find('>').map(|gt_pos| after_tag_name + gt_pos + 1),
        _ => None,
    }
}

/// Finds the earliest occurrence of a specific thinking tag prefix.
fn find_tag_for_prefix(
    s: &str,
    lower: &str,
    prefix: &str,
    kind: TagKind,
) -> Option<(usize, usize)> {
    let mut search_from = 0;
    loop {
        let rel_start = lower.get(search_from..)?.find(prefix)?;
        let abs_start = search_from + rel_start;
        let after_tag_name = abs_start + prefix.len();
        match parse_tag_end(s, after_tag_name, kind) {
            Some(end) => return Some((abs_start, end)),
            None => search_from = abs_start + 1,
        }
    }
}

/// Finds the earliest opening or closing thinking tag.
fn find_tag(s: &str, kind: TagKind) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    kind.prefixes()
        .into_iter()
        .filter_map(|prefix| find_tag_for_prefix(s, &lower, prefix, kind))
        .min_by_key(|(start, _)| *start)
}

/// Removes thinking tags and their enclosed content from a line.
/// Returns `(cleaned_line, in_thinking_after, should_drop_line)`.
fn strip_thinking_from_line(line: &str, mut in_thinking: bool) -> (String, bool, bool) {
    let mut result = String::new();
    let mut cursor = 0;
    let originally_blank = line.trim().is_empty();

    while cursor < line.len() {
        let slice = &line[cursor..];
        match in_thinking {
            true => match find_tag(slice, TagKind::Close) {
                Some((_, c_end)) => {
                    cursor += c_end;
                    in_thinking = false;
                }
                None => cursor = line.len(),
            },
            false => match find_tag(slice, TagKind::Open) {
                Some((o_start, o_end)) => {
                    result.push_str(&slice[..o_start]);
                    cursor += o_end;
                    in_thinking = true;
                }
                None => {
                    result.push_str(slice);
                    cursor = line.len();
                }
            },
        }
    }

    let dropped = !originally_blank && result.trim().is_empty();
    (result, in_thinking, dropped)
}

/// Splits `markdown` into lines and returns the indices of every line that is
/// an `## Assistant` / `## User` heading.
fn heading_positions(text: &str) -> Vec<usize> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| Speaker::from_heading(line).is_some())
        .map(|(idx, _)| idx)
        .collect()
}

/// Strips tool-invocation and thinking blocks while preserving speaker prose.
///
/// The document is split into *turns* at every `## Assistant` / `## User`
/// heading. Within each turn we drop tool and thinking material:
///
/// * `<thinking>…</thinking>` blocks
/// * `**Tool Call:**` (or `**Tool Calls:**`) blocks, which run until the next
///   speaker heading (whichever comes first). When the whole document has no
///   speaker headings, a tool block ends at the first blank line instead.
///
/// Empty duplicate headings (such as repeated `## Assistant` headings that
/// contained only tool calls / thinking) are omitted.
///
/// Everything else — the assistant's prose and the user's own words — is kept verbatim.
///
/// # Examples
///
/// ```
/// let md = "## Assistant\n<thinking>internal thoughts</thinking>\nnormal text\n**Tool Call:** Bash\nStatus: Completed\n## User\nhi";
/// let out = contextor::strip_tool_blocks(md);
/// assert_eq!(out, "## Assistant\nnormal text\n## User\nhi");
/// ```
pub fn strip_tool_blocks(markdown: &str) -> String {
    let headings = heading_positions(markdown);
    let lines: Vec<&str> = markdown.lines().collect();

    match headings.is_empty() {
        // No turn boundaries: a tool block runs to the end of the document.
        true => strip_tool_blocks_in_range(&lines, 0, lines.len(), true),
        false => {
            let mut out = strip_segmented_turns(&lines, &headings, markdown.len());
            append_trailing_newline(&mut out, markdown);
            out
        }
    }
}

/// Processes speaker-delimited turn segments across `lines`.
fn strip_segmented_turns(lines: &[&str], headings: &[usize], capacity: usize) -> String {
    let mut boundaries = vec![0usize];
    boundaries.extend(headings.iter().copied());
    boundaries.push(lines.len());

    let mut out = String::with_capacity(capacity);
    for window in boundaries.windows(2) {
        emit_segment(&mut out, lines, window[0], window[1]);
    }
    out
}

/// Cleans and appends a single segment `[seg_start..seg_end)` if non-empty.
fn emit_segment(out: &mut String, lines: &[&str], seg_start: usize, seg_end: usize) {
    match seg_start == seg_end {
        true => return,
        false => {}
    }

    match Speaker::from_heading(lines[seg_start]) {
        Some(_) => {
            let body = strip_tool_blocks_in_range(lines, seg_start + 1, seg_end, true);
            match body.trim().is_empty() {
                true => {}
                false => {
                    append_non_empty(out, lines[seg_start]);
                    out.push('\n');
                    out.push_str(&body);
                }
            }
        }
        None => {
            let body = strip_tool_blocks_in_range(lines, seg_start, seg_end, true);
            match body.trim().is_empty() {
                true => {}
                false => append_non_empty(out, &body),
            }
        }
    }
}

/// Appends `text` to `out`, inserting a separating newline if `out` is non-empty.
fn append_non_empty(out: &mut String, text: &str) {
    match out.is_empty() {
        true => {}
        false => out.push('\n'),
    }
    out.push_str(text);
}

/// Preserves the original trailing newline when `out` has content.
fn append_trailing_newline(out: &mut String, original: &str) {
    match original.ends_with('\n') && !out.ends_with('\n') && !out.is_empty() {
        true => out.push('\n'),
        false => {}
    }
}

/// Strips tool and thinking blocks from `lines[from..to)`.
fn strip_tool_blocks_in_range(
    lines: &[&str],
    from: usize,
    to: usize,
    stop_at_heading: bool,
) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut i = from;
    let mut in_thinking = false;

    while i < to {
        let line = lines[i];
        match is_tool_block_start(line) {
            true => {
                i = skip_tool_block(lines, i + 1, to, stop_at_heading);
            }
            false => {
                let (cleaned, next_in_thinking, dropped) =
                    strip_thinking_from_line(line, in_thinking);
                in_thinking = next_in_thinking;
                match dropped {
                    true => {}
                    false => kept.push(cleaned),
                }
                i += 1;
            }
        }
    }

    join_collapsing_blank_lines(&kept)
}

/// Advances past a tool block until the next boundary or `to`.
fn skip_tool_block(lines: &[&str], mut idx: usize, to: usize, stop_at_heading: bool) -> usize {
    while idx < to {
        let should_stop = match stop_at_heading {
            true => Speaker::from_heading(lines[idx]).is_some(),
            false => lines[idx].trim().is_empty(),
        };
        match should_stop {
            true => break,
            false => idx += 1,
        }
    }
    idx
}

/// Joins kept lines while collapsing consecutive blank lines into one.
fn join_collapsing_blank_lines(kept: &[String]) -> String {
    let mut out = String::new();
    let mut prev_blank = false;

    for (idx, line) in kept.iter().enumerate() {
        let blank = line.trim().is_empty();
        match (blank, prev_blank) {
            (true, true) => {
                prev_blank = true;
            }
            _ => {
                match idx > 0 {
                    true => out.push('\n'),
                    false => {}
                }
                out.push_str(line);
                prev_blank = blank;
            }
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_prose_around_tool_calls() {
        let md = "## Assistant\nnormal text\n**Tool Call:** Bash\nStatus: Completed\n## User\nhi";
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## Assistant\nnormal text\n## User\nhi");
    }

    #[test]
    fn strips_thinking_block() {
        let md = "## Assistant\n<thinking>secret reasoning</thinking>\nvisible answer\n## User\nok";
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## Assistant\nvisible answer\n## User\nok");
    }

    #[test]
    fn strips_multiline_thinking() {
        let md = "## Assistant\n<thinking>\nline one\nline two\n</thinking>\nafter\n## User\nx";
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## Assistant\nafter\n## User\nx");
    }

    #[test]
    fn strips_inline_thinking_inside_prose() {
        let md = "## Assistant\nHello <thinking>internal notes</thinking>world!\n## User\nhi";
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## Assistant\nHello world!\n## User\nhi");
    }

    #[test]
    fn strips_think_and_thought_variants() {
        let md = "## Assistant\n<think>1</think><thought>2</thought>visible\n## User\nhi";
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## Assistant\nvisible\n## User\nhi");
    }

    #[test]
    fn case_insensitive_headings() {
        let md = "## assistant\njunk\n## USER\nreply";
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## assistant\njunk\n## USER\nreply");
    }

    #[test]
    fn leaves_text_without_headings_untouched_except_tools() {
        let md = "hi\n**Tool Call:** X\nStatus: Completed\nbye";
        assert_eq!(strip_tool_blocks(md), "hi");
    }

    #[test]
    fn handles_assistant_to_assistant() {
        let md = "## Assistant\ntools\n**Tool Call:** A\n## Assistant\nanswer2";
        assert_eq!(
            strip_tool_blocks(md),
            "## Assistant\ntools\n## Assistant\nanswer2"
        );
    }

    #[test]
    fn drops_empty_duplicate_assistant_headings() {
        let md = "## User\nquestion\n## Assistant\n**Tool Call:** A\n## Assistant\n**Tool Call:** B\n## Assistant\nreal answer";
        assert_eq!(
            strip_tool_blocks(md),
            "## User\nquestion\n## Assistant\nreal answer"
        );
    }

    #[test]
    fn example_1_strips_thinking_and_tool_call() {
        let md = concat!(
            "## Assistant\n",
            "\n",
            "<thinking>\n",
            "Понятно — workspace dependencies не могут быть optional.\n",
            "</thinking>\n",
            "\n",
            "Понял — workspace dependencies не могут быть `optional`.\n",
            "\n",
            "**Tool Call: Cargo.toml** <- НАЧАЛО ВЫРЕЗАНИЯ\n",
            "Status: Completed\n",
            "\n",
            "Diff: Cargo.toml\n",
            "```\n",
            "[workspace]\n",
            "resolver = \"2\"\n",
            "```\n",
            "\n",
            "## Assistant <- КОНЕЦ ВЫРЕЗАНИЯ\n",
            "\n",
            "Теперь поправлю в `libera-reader/Cargo.toml`.\n",
        );
        let out = strip_tool_blocks(md);
        let expected = concat!(
            "## Assistant\n",
            "\n",
            "Понял — workspace dependencies не могут быть `optional`.\n",
            "\n",
            "## Assistant <- КОНЕЦ ВЫРЕЗАНИЯ\n",
            "\n",
            "Теперь поправлю в `libera-reader/Cargo.toml`.\n",
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn example_2_strips_read_tool_call() {
        let md = concat!(
            "## Assistant\n",
            "\n",
            "Теперь добавлю запуск `dhat::Profiler` в `main`:\n",
            "\n",
            "**Tool Call: Read file `crates/libera-reader/src/main.rs` (lines 45-70)** <- НАЧАЛО ВЫРЕЗАНИЯ\n",
            "Status: Completed\n",
            "\n",
            "```crates/libera-reader/src/main.rs\n",
            "    45\n",
            "```\n",
            "\n",
            "**Tool Call: crates/libera-reader/src/main.rs**\n",
            "Status: Completed\n",
            "\n",
            "Diff: crates/libera-reader/src/main.rs\n",
            "```\n",
            "// Conditional global allocator...\n",
            "```\n",
            "\n",
            "## Assistant <- КОНЕЦ ВЫРЕЗАНИЯ\n",
            "\n",
            "Хорошо. Шаги 7 и 8 готовы.\n",
        );
        let out = strip_tool_blocks(md);
        let expected = concat!(
            "## Assistant\n",
            "\n",
            "Теперь добавлю запуск `dhat::Profiler` в `main`:\n",
            "\n",
            "## Assistant <- КОНЕЦ ВЫРЕЗАНИЯ\n",
            "\n",
            "Хорошо. Шаги 7 и 8 готовы.\n",
        );
        assert_eq!(out, expected);
    }

    #[test]
    fn assistant_to_user_strips_body() {
        let md = concat!(
            "## Assistant\n",
            "<thinking>call a tool</thinking>\n",
            "**Tool Call:** Bash\n",
            "Status: Completed\n",
            "done\n",
            "## User\n",
            "спасибо\n",
        );
        let out = strip_tool_blocks(md);
        assert_eq!(out, "## User\nспасибо\n");
    }
    #[test]
    fn multiple_tool_blocks_in_a_row() {
        let md = "## Assistant\n\n**Tool Call:** A\nStatus: Completed\n\n**Tool Call:** B\nStatus: Completed\n## User\nhi";
        assert_eq!(strip_tool_blocks(md), "## User\nhi");
    }

    #[test]
    fn trailing_turn_with_no_following_heading_kept() {
        let md = "## Assistant\nscratch\n**Tool Call:** X\n## User\nreal answer\nmore answer";
        assert_eq!(
            strip_tool_blocks(md),
            "## Assistant\nscratch\n## User\nreal answer\nmore answer"
        );
    }

    #[test]
    fn empty_input_is_unchanged() {
        assert_eq!(strip_tool_blocks(""), "");
    }

    #[test]
    fn only_headings_no_body() {
        let md = "## Assistant\n## User\n## Assistant\n";
        assert_eq!(strip_tool_blocks(md), "");
    }
}
