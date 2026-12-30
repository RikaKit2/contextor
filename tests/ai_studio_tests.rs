use contextor::{InputFormat, OutputOptions, ResolvedFormat, detect_format, process_content};
use std::path::Path;

#[test]
fn skips_thoughts_and_merges_consecutive_chunks() {
    let json = r#"{
      "chunkedPrompt": {
        "chunks": [
          { "role": "user", "youtubeVideo": { "id": "abc123xyz" } },
          { "role": "user", "text": "Watch this video" },
          { "role": "model", "isThought": true, "text": "Internal reasoning..." },
          { "role": "model", "isThought": false, "text": "Summary of the video." }
        ]
      }
    }"#;

    let result = process_content(
        json,
        Some(Path::new("chat.json")),
        &OutputOptions::default(),
    )
    .expect("conversion failed");
    assert_eq!(result.stats.format, ResolvedFormat::AiStudio);
    assert_eq!(result.stats.user_turns, 1);
    assert_eq!(result.stats.assistant_turns, 1);
    assert!(
        result
            .output
            .contains("*[YouTube: https://www.youtube.com/watch?v=abc123xyz]*")
    );
    assert!(result.output.contains("Watch this video"));
    assert!(result.output.contains("Summary of the video."));
    assert!(!result.output.contains("Internal reasoning"));
}

#[test]
fn omits_grounding_links_completely() {
    let json = r#"[
      { "role": "user", "text": "Explain Rust." },
      {
        "role": "model",
        "text": "Rust is a systems language.",
        "grounding": {
          "groundingSources": [
            { "title": "Rust Book", "uri": "https://doc.rust-lang.org/book/", "referenceNumber": 1 },
            { "title": "Rust Site", "uri": "https://www.rust-lang.org/", "referenceNumber": 2 }
          ]
        }
      },
      {
        "role": "model",
        "grounding": {
          "groundingSources": [
            { "title": "Only Link", "uri": "https://example.com/only-link", "referenceNumber": 3 }
          ]
        }
      }
    ]"#;

    let result = process_content(json, None, &OutputOptions::default()).expect("conversion failed");
    assert_eq!(result.stats.format, ResolvedFormat::AiStudio);
    assert_eq!(result.stats.total_turns, 2);
    assert!(result.output.contains("Rust is a systems language."));
    assert!(!result.output.contains("Ссылки и источники"));
    assert!(!result.output.contains("doc.rust-lang.org"));
    assert!(!result.output.contains("rust-lang.org"));
    assert!(!result.output.contains("example.com/only-link"));
}

#[test]
fn supports_no_headers_and_drive_attachments() {
    let json = r#"{
      "chunks": [
        { "role": "user", "driveDocument": { "id": "doc42" }, "driveImage": { "id": "img99" } },
        { "role": "model", "text": "Reviewed both attachments." }
      ]
    }"#;

    let opts = OutputOptions {
        format: InputFormat::AiStudio,
        strip_timestamps: false,
        merge_consecutive: false,
        no_headers: true,
    };
    let result = process_content(json, None, &opts).expect("conversion failed");
    assert!(!result.output.contains("## 👤 Пользователь"));
    assert!(!result.output.contains("## 🤖 Агент"));
    assert!(result.output.contains("doc42"));
    assert!(result.output.contains("img99"));
    assert!(result.output.contains("Reviewed both attachments."));
}

#[test]
fn detects_json_from_content_or_extension() {
    assert_eq!(
        detect_format("{\"chunks\":[]}", None),
        ResolvedFormat::AiStudio
    );
    assert_eq!(
        detect_format("plain", Some(Path::new("export.JSON"))),
        ResolvedFormat::AiStudio
    );
}
