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

/// True for a line that opens a tool block we want to strip.
///
/// Recognized opening marker is a tool-call line:
/// `**Tool Call` / `**Tool Calls` (the assistant invoking an external tool).
fn is_tool_block_start(line: &str) -> bool {
    line.trim_start().starts_with("**Tool Call")
}

/// Finds the earliest opening thinking tag (`<thinking>`, `<think>`, `<thought>`).
fn find_tag_open(s: &str) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let tags = ["<thinking", "<think", "<thought"];
    let mut best: Option<(usize, usize)> = None;

    for tag in &tags {
        let mut search_from = 0;
        while let Some(start) = lower[search_from..].find(tag) {
            let abs_start = search_from + start;
            let after_tag_name = abs_start + tag.len();
            if after_tag_name <= s.len() {
                let next_char = s[after_tag_name..].chars().next();
                match next_char {
                    Some('>') => {
                        let end = after_tag_name + 1;
                        if best.map_or(true, |(b_start, _)| abs_start < b_start) {
                            best = Some((abs_start, end));
                        }
                    }
                    Some(c) if c.is_whitespace() || c == '/' => {
                        if let Some(gt_pos) = s[after_tag_name..].find('>') {
                            let end = after_tag_name + gt_pos + 1;
                            if best.map_or(true, |(b_start, _)| abs_start < b_start) {
                                best = Some((abs_start, end));
                            }
                        }
                    }
                    _ => {}
                }
            }
            search_from = abs_start + 1;
        }
    }
    best
}

/// Finds the earliest closing thinking tag (`</thinking>`, `</think>`, `</thought>`).
fn find_tag_close(s: &str) -> Option<(usize, usize)> {
    let lower = s.to_ascii_lowercase();
    let tags = ["</thinking", "</think", "</thought"];
    let mut best: Option<(usize, usize)> = None;

    for tag in &tags {
        let mut search_from = 0;
        while let Some(start) = lower[search_from..].find(tag) {
            let abs_start = search_from + start;
            let after_tag_name = abs_start + tag.len();
            if after_tag_name <= s.len() {
                let next_char = s[after_tag_name..].chars().next();
                match next_char {
                    Some('>') => {
                        let end = after_tag_name + 1;
                        if best.map_or(true, |(b_start, _)| abs_start < b_start) {
                            best = Some((abs_start, end));
                        }
                    }
                    Some(c) if c.is_whitespace() => {
                        if let Some(gt_pos) = s[after_tag_name..].find('>') {
                            let end = after_tag_name + gt_pos + 1;
                            if best.map_or(true, |(b_start, _)| abs_start < b_start) {
                                best = Some((abs_start, end));
                            }
                        }
                    }
                    _ => {}
                }
            }
            search_from = abs_start + 1;
        }
    }
    best
}

/// Removes thinking tags and their enclosed content from a line.
/// Returns `(cleaned_line, in_thinking_after, should_drop_line)`.
fn strip_thinking_from_line(line: &str, mut in_thinking: bool) -> (String, bool, bool) {
    let mut result = String::new();
    let mut cursor = 0;
    let originally_blank = line.trim().is_empty();

    while cursor < line.len() {
        let slice = &line[cursor..];
        if in_thinking {
            if let Some((_, c_end)) = find_tag_close(slice) {
                cursor += c_end;
                in_thinking = false;
            } else {
                cursor = line.len();
            }
        } else {
            if let Some((o_start, o_end)) = find_tag_open(slice) {
                result.push_str(&slice[..o_start]);
                cursor += o_end;
                in_thinking = true;
            } else {
                result.push_str(slice);
                cursor = line.len();
            }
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

    if headings.is_empty() {
        // No turn boundaries: a tool block runs to the end of the document.
        return strip_tool_blocks_in_range(&lines, 0, lines.len(), true);
    }

    // Build segments: every region between two consecutive indices from
    // {0, headings[0], headings[1], ... , lines.len()}.
    let mut boundaries = vec![0usize];
    boundaries.extend(headings.iter().copied());
    boundaries.push(lines.len());

    let mut out = String::with_capacity(markdown.len());

    for w in boundaries.windows(2) {
        let seg_start = w[0];
        let seg_end = w[1];

        if seg_start == seg_end {
            // Empty segment (two headings in a row): nothing to emit.
            continue;
        }

        let is_heading_segment = Speaker::from_heading(lines[seg_start]).is_some();

        if is_heading_segment {
            let body = strip_tool_blocks_in_range(&lines, seg_start + 1, seg_end, true);
            // Only emit heading if the cleaned body has content
            if !body.trim().is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(lines[seg_start]);
                out.push('\n');
                out.push_str(&body);
            }
        } else {
            // Pre-heading lead-in: just the cleaned text (no heading to keep).
            let body = strip_tool_blocks_in_range(&lines, seg_start, seg_end, true);
            if !body.trim().is_empty() {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&body);
            }
        }
    }

    // Preserve the original trailing newline, if any.
    if markdown.ends_with('\n') && !out.ends_with('\n') && !out.is_empty() {
        out.push('\n');
    }

    out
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

        if is_tool_block_start(line) {
            // Drop the entire tool block.
            i += 1;
            while i < to {
                if stop_at_heading && Speaker::from_heading(lines[i]).is_some() {
                    break; // next turn starts here; stop stripping
                }
                if !stop_at_heading && lines[i].trim().is_empty() {
                    break; // no headings: a blank line ends the block
                }
                i += 1;
            }
            continue;
        }

        let (cleaned, next_in_thinking, dropped) = strip_thinking_from_line(line, in_thinking);
        in_thinking = next_in_thinking;

        if !dropped {
            kept.push(cleaned);
        }

        i += 1;
    }

    // Collapse runs of blank lines that may have formed where a block was
    // removed, but preserve a single blank line of separation when present.
    let mut out = String::new();
    let mut prev_blank = false;
    for (idx, l) in kept.iter().enumerate() {
        let blank = l.trim().is_empty();
        if blank && prev_blank {
            prev_blank = true;
            continue;
        }
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(l);
        prev_blank = blank;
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
