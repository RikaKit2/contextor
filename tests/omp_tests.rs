use contextor::{
    InputFormat, OutputOptions, ResolvedFormat, Role, parse_dump, process_content, write_filtered,
};
use std::io::Cursor;

#[test]
fn parses_basic_omp_dialogue() {
    let input = r#"## User · 2026-10-25T10:00:00.000Z

Привет! Напиши утилиту.

## Assistant · 2026-10-25T10:00:05.000Z

Конечно, вот решение:
```rust
fn main() {}
```
"#;

    let messages = parse_dump(Cursor::new(input)).expect("parse failed");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[0].content, "Привет! Напиши утилиту.");
    assert_eq!(messages[0].header, "## User · 2026-10-25T10:00:00.000Z");
    assert_eq!(messages[1].role, Role::Assistant);
    assert!(messages[1].content.contains("Конечно, вот решение:"));
    assert!(messages[1].content.contains("fn main() {}"));
}

#[test]
fn strips_thinking_think_and_thought_tags() {
    let input = r#"## User · 2026-10-25T10:00:00.000Z

Как дела?

## Assistant · 2026-10-25T10:00:05.000Z

<thinking>
User is asking how things are.
</thinking>
<think>short</think>
<thought>another</thought>

Отлично, готов к работе!
"#;

    let messages = parse_dump(Cursor::new(input)).expect("parse failed");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].content, "Отлично, готов к работе!");
}

#[test]
fn strips_tool_calls_and_results() {
    let input = r#"## User · 2026-10-25T10:00:00.000Z

Проверь статус.

## Assistant · 2026-10-25T10:00:02.000Z

### Tool Call: bash
// Running check
```yaml
command: cargo check
```

### Tool Result: bash · 2026-10-25T10:00:04.000Z
```
Finished in 0.5s
```

## Assistant · 2026-10-25T10:00:05.000Z

Все проверки прошли успешно!
"#;

    let messages = parse_dump(Cursor::new(input)).expect("parse failed");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].content, "Проверь статус.");
    assert_eq!(messages[1].content, "Все проверки прошли успешно!");
}

#[test]
fn strips_system_event_blocks_and_footnotes() {
    let input = r#"## System Prompt

You are omp assistant.

## Configuration

Model: gemini

## User · 2026-10-25T10:00:00.000Z

Тест

## launch-completion · 2026-10-25T10:00:02.000Z

Process exited with 0.

## File Mention · 2026-10-25T10:00:03.000Z

File content.

## Assistant · 2026-10-25T10:00:05.000Z

Ответ

---
LLM request JSON: /tmp/req.json
This file persists on disk and may contain raw context/secrets — treat accordingly.
"#;

    let messages = parse_dump(Cursor::new(input)).expect("parse failed");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].content, "Тест");
    assert_eq!(messages[1].content, "Ответ");
}

#[test]
fn preserves_user_embedded_headings() {
    let input = r#"## User · 2026-10-25T10:00:00.000Z

Вот план:
## Раздел 1
Описание 1
## Раздел 2
Описание 2

## Assistant · 2026-10-25T10:00:05.000Z

План принят!
"#;

    let messages = parse_dump(Cursor::new(input)).expect("parse failed");
    assert_eq!(messages.len(), 2);
    assert!(messages[0].content.contains("## Раздел 1"));
    assert!(messages[0].content.contains("## Раздел 2"));
    assert_eq!(messages[1].content, "План принят!");
}

#[test]
fn supports_strip_timestamps_and_merge_consecutive() {
    let input = r#"## User · 2026-10-25T10:00:00.000Z

Запрос

## Assistant · 2026-10-25T10:00:01.000Z

Часть 1

## Assistant · 2026-10-25T10:00:02.000Z (took 5s)

Часть 2
"#;

    let messages = parse_dump(Cursor::new(input)).expect("parse failed");
    let mut out = Vec::new();
    let opts = OutputOptions {
        format: InputFormat::Omp,
        strip_timestamps: true,
        merge_consecutive: true,
        no_headers: false,
    };
    write_filtered(&mut out, &messages, &opts).expect("write failed");
    let rendered = String::from_utf8(out).expect("utf8 failed");
    assert!(rendered.contains("## User\n\nЗапрос"));
    assert!(rendered.contains("## Assistant\n\nЧасть 1\n\nЧасть 2"));
    assert!(!rendered.contains("2026-10-25"));
}

#[test]
fn auto_detects_omp_dump() {
    let input = "## User · 2026-10-25T10:00:00.000Z\n\nHi\n\n## Assistant · 2026-10-25T10:00:01.000Z\n\nHello\n";
    let result = process_content(input, None, &OutputOptions::default()).expect("process failed");
    assert_eq!(result.stats.format, ResolvedFormat::Omp);
    assert_eq!(result.stats.total_turns, 2);
}
