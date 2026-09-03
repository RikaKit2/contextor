use std::fs;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Режимы работы утилиты contextor.
enum RunConfig {
    /// Интерактивный опрос путей через терминал.
    Interactive,
    /// Обработка конкретного входного файла с сохранением в выходной файл.
    FileToFile { input: PathBuf, output: PathBuf },
    /// Обработка входного файла с выводом в stdout.
    FileToStdout { input: PathBuf },
    /// Чтение из stdin и вывод в stdout (конвейерный режим).
    Pipe,
}

/// Ошибки валидации входного markdown-файла.
#[derive(Debug)]
enum ValidationError {
    Empty,
    NotFound(PathBuf),
    NotAFile(PathBuf),
    InvalidExtension(PathBuf),
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidationError::Empty => write!(f, "путь не может быть пустым"),
            ValidationError::NotFound(p) => write!(f, "файл не найден: {}", p.display()),
            ValidationError::NotAFile(p) => {
                write!(
                    f,
                    "указанный путь не является файлом (возможно, это директория): {}",
                    p.display()
                )
            }
            ValidationError::InvalidExtension(p) => {
                write!(
                    f,
                    "файл должен иметь расширение .md или .markdown (указан: {})",
                    p.display()
                )
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();

    let config = match parse_cli_config(&args) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("Ошибка: {err}");
            print_help();
            return ExitCode::FAILURE;
        }
    };

    match execute(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Ошибка: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Разбор аргументов командной строки.
fn parse_cli_config(args: &[String]) -> Result<RunConfig, String> {
    let mut input_path: Option<PathBuf> = None;
    let mut output_target: Option<PathBuf> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "-o" | "--output" => {
                i += 1;
                if i >= args.len() {
                    return Err(format!("пропущено значение для флага {}", args[i - 1]));
                }
                output_target = Some(PathBuf::from(&args[i]));
            }
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("неизвестный флаг '{other}'"));
            }
            path => {
                if input_path.is_some() {
                    return Err("передано несколько входных путей".to_string());
                }
                input_path = Some(PathBuf::from(path));
            }
        }
        i += 1;
    }

    match (input_path, output_target) {
        // Указан входной файл и путь назначения (файл или папка)
        (Some(input), Some(output_target)) => {
            validate_markdown_file(&input).map_err(|e| e.to_string())?;
            let output = resolve_output_path(&input, &output_target);
            Ok(RunConfig::FileToFile { input, output })
        }
        // Указан только входной файл -> вывод в stdout
        (Some(input), None) => {
            validate_markdown_file(&input).map_err(|e| e.to_string())?;
            Ok(RunConfig::FileToStdout { input })
        }
        // Входной файл не указан, но задан флаг -o
        (None, Some(_)) => Err("флаг -o (--output) требует указания входного файла".to_string()),
        // Аргументы отсутствуют:
        (None, None) => {
            if io::stdin().is_terminal() {
                Ok(RunConfig::Interactive)
            } else {
                Ok(RunConfig::Pipe)
            }
        }
    }
}

/// Выполнение задачи в соответствии с выбранной конфигурацией.
fn execute(config: RunConfig) -> Result<(), String> {
    match config {
        RunConfig::Interactive => run_interactive(),
        RunConfig::FileToFile { input, output } => run_file_to_file(&input, &output),
        RunConfig::FileToStdout { input } => run_file_to_stdout(&input),
        RunConfig::Pipe => run_pipe(),
    }
}

/// Интерактивный режим работы с запросом путей у пользователя.
fn run_interactive() -> Result<(), String> {
    println!("=== Contextor: очистка markdown от tool calls и thinking блоков ===\n");

    let input_path = prompt_input_file().map_err(|e| format!("ошибка ввода: {e}"))?;
    let output_path = prompt_output_path(&input_path).map_err(|e| format!("ошибка ввода: {e}"))?;

    println!("\nОбработка файла '{}'...", input_path.display());
    run_file_to_file(&input_path, &output_path)?;

    println!("Готово! Результат сохранен в: {}", output_path.display());
    Ok(())
}

/// Запрос пути к исходному .md файлу с валидацией.
fn prompt_input_file() -> io::Result<PathBuf> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();

    loop {
        print!("Введите путь к целевому .md файлу: ");
        stdout.flush()?;

        let mut line = String::new();
        if stdin.read_line(&mut line)? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Ввод прерван"));
        }

        let cleaned = clean_path_input(&line);
        if cleaned.is_empty() {
            println!("  [!] Путь не может быть пустым. Попробуйте снова.\n");
            continue;
        }

        let path = PathBuf::from(cleaned);
        match validate_markdown_file(&path) {
            Ok(()) => return Ok(path),
            Err(err) => {
                println!("  [!] Ошибка: {err}. Попробуйте снова.\n");
            }
        }
    }
}

/// Запрос пути к выходному файлу или папке.
fn prompt_output_path(input_path: &Path) -> io::Result<PathBuf> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();

    let default_output_name = {
        let stem = input_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("out");
        format!("{}_clean.md", stem)
    };

    let default_target = match input_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(&default_output_name),
        _ => PathBuf::from(&default_output_name),
    };

    loop {
        print!(
            "Введите путь к выходному файлу или папке [по умолчанию: {}]: ",
            default_target.display()
        );
        stdout.flush()?;

        let mut line = String::new();
        if stdin.read_line(&mut line)? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Ввод прерван"));
        }

        let cleaned = clean_path_input(&line);
        if cleaned.is_empty() {
            return Ok(default_target);
        }

        let output_target = PathBuf::from(cleaned);
        let resolved = resolve_output_path(input_path, &output_target);
        return Ok(resolved);
    }
}

/// Очистка строки ввода от лишних пробелов и кавычек.
fn clean_path_input(raw: &str) -> &str {
    let trimmed = raw.trim();
    if (trimmed.starts_with('"') && trimmed.ends_with('"'))
        || (trimmed.starts_with('\'') && trimmed.ends_with('\''))
    {
        if trimmed.len() >= 2 {
            &trimmed[1..trimmed.len() - 1].trim()
        } else {
            trimmed
        }
    } else {
        trimmed
    }
}

/// Валидация существования, типа и расширения markdown-файла.
fn validate_markdown_file(path: &Path) -> Result<(), ValidationError> {
    if path.as_os_str().is_empty() {
        return Err(ValidationError::Empty);
    }
    if !path.exists() {
        return Err(ValidationError::NotFound(path.to_path_buf()));
    }
    if !path.is_file() {
        return Err(ValidationError::NotAFile(path.to_path_buf()));
    }

    let is_markdown = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
        .unwrap_or(false);

    if !is_markdown {
        return Err(ValidationError::InvalidExtension(path.to_path_buf()));
    }

    Ok(())
}

/// Разрешение выходного пути: если передан путь к директории (существующей или со слэшем),
/// сохраняет файл с именем исходного файла внутри этой директории.
fn resolve_output_path(input_path: &Path, output_target: &Path) -> PathBuf {
    let target_str = output_target.to_string_lossy();
    let is_dir = output_target.is_dir() || target_str.ends_with('/') || target_str.ends_with('\\');

    if is_dir {
        let file_name = input_path
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("out.md"));
        output_target.join(file_name)
    } else {
        output_target.to_path_buf()
    }
}

/// Чтение входного файла, очистка и запись в выходной файл.
fn run_file_to_file(input_path: &Path, output_path: &Path) -> Result<(), String> {
    let content = fs::read_to_string(input_path)
        .map_err(|e| format!("не удалось прочитать '{}': {e}", input_path.display()))?;

    let cleaned = contextor::strip_tool_blocks(&content);

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("не удалось создать директорию '{}': {e}", parent.display())
            })?;
        }
    }

    fs::write(output_path, &cleaned)
        .map_err(|e| format!("не удалось записать в '{}': {e}", output_path.display()))?;

    Ok(())
}

/// Чтение файла и вывод очищенного контента в stdout.
fn run_file_to_stdout(input_path: &Path) -> Result<(), String> {
    let content = fs::read_to_string(input_path)
        .map_err(|e| format!("не удалось прочитать '{}': {e}", input_path.display()))?;

    let cleaned = contextor::strip_tool_blocks(&content);

    let mut stdout = io::stdout().lock();
    stdout
        .write_all(cleaned.as_bytes())
        .map_err(|e| format!("ошибка записи в stdout: {e}"))?;

    Ok(())
}

/// Потоковая обработка из stdin в stdout.
fn run_pipe() -> Result<(), String> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("ошибка чтения из stdin: {e}"))?;

    let cleaned = contextor::strip_tool_blocks(&buf);

    let mut stdout = io::stdout().lock();
    stdout
        .write_all(cleaned.as_bytes())
        .map_err(|e| format!("ошибка записи в stdout: {e}"))?;

    Ok(())
}

fn print_help() {
    println!(
        "\
Использование:
  contextor <input.md> [-o <output_file_or_dir>]
  contextor <input.md>                     # вывод очищенного текста в stdout
  contextor                                # интерактивный опрос (в терминале) или чтение stdin (в пайпе)

Опции:
  -o, --output <PATH>   Путь к выходному файлу или папке назначения
  -h, --help            Показать эту справку"
    );
}
