use contextor::strip_tool_blocks;
use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{self, BufRead, ErrorKind::UnexpectedEof, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Режимы работы утилиты contextor.
enum RunConfig {
    /// Вывод справки об использовании.
    Help,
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

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
    let args: Vec<String> = env::args().collect();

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
            "-h" | "--help" => return Ok(RunConfig::Help),
            "-o" | "--output" => {
                let flag = args[i].as_str();
                i += 1;
                match args.get(i) {
                    Some(val) => output_target = Some(PathBuf::from(val)),
                    None => return Err(format!("пропущено значение для флага {flag}")),
                }
            }
            other if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("неизвестный флаг '{other}'"));
            }
            path => match input_path.is_some() {
                true => return Err("передано несколько входных путей".to_string()),
                false => input_path = Some(PathBuf::from(path)),
            },
        }
        i += 1;
    }

    resolve_run_config(input_path, output_target)
}

/// Определение итогового режима работы по разобранным аргументам.
fn resolve_run_config(
    input_path: Option<PathBuf>,
    output_target: Option<PathBuf>,
) -> Result<RunConfig, String> {
    match (input_path, output_target) {
        (Some(input), Some(output_target)) => {
            validate_markdown_file(&input).map_err(|e| e.to_string())?;
            let output = resolve_output_path(&input, &output_target);
            Ok(RunConfig::FileToFile { input, output })
        }
        (Some(input), None) => {
            validate_markdown_file(&input).map_err(|e| e.to_string())?;
            Ok(RunConfig::FileToStdout { input })
        }
        (None, Some(_)) => Err("флаг -o (--output) требует указания входного файла".to_string()),
        (None, None) => match io::stdin().is_terminal() {
            true => Ok(RunConfig::Interactive),
            false => Ok(RunConfig::Pipe),
        },
    }
}

/// Выполнение задачи в соответствии с выбранной конфигурацией.
fn execute(config: RunConfig) -> Result<(), String> {
    match config {
        RunConfig::Help => {
            print_help();
            Ok(())
        }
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

/// Чтение строки из stdin с приглашением к вводу.
fn read_prompt_line(
    stdin: &mut io::StdinLock<'_>,
    stdout: &mut io::Stdout,
    prompt: &str,
) -> io::Result<String> {
    print!("{prompt}");
    stdout.flush()?;

    let mut line = String::new();
    match stdin.read_line(&mut line)? {
        0 => Err(io::Error::new(UnexpectedEof, "Ввод прерван")),
        _ => Ok(line),
    }
}

/// Запрос пути к исходному .md файлу с валидацией.
fn prompt_input_file() -> io::Result<PathBuf> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();

    loop {
        let line = read_prompt_line(
            &mut stdin,
            &mut stdout,
            "Введите путь к целевому .md файлу: ",
        )?;
        let cleaned = clean_path_input(&line);
        match cleaned.is_empty() {
            true => {
                println!("  [!] Путь не может быть пустым. Попробуйте снова.\n");
            }
            false => {
                let path = PathBuf::from(cleaned);
                match validate_markdown_file(&path) {
                    Ok(()) => return Ok(path),
                    Err(err) => println!("  [!] Ошибка: {err}. Попробуйте снова.\n"),
                }
            }
        }
    }
}

/// Формирование пути назначения по умолчанию рядом с входным файлом.
fn default_output_target(input_path: &Path) -> PathBuf {
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("out");
    let default_name = format!("{stem}_clean.md");

    match input_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(&default_name),
        _ => PathBuf::from(&default_name),
    }
}

/// Запрос пути к выходному файлу или папке.
fn prompt_output_path(input_path: &Path) -> io::Result<PathBuf> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();
    let default_target = default_output_target(input_path);
    let prompt = format!(
        "Введите путь к выходному файлу или папке [по умолчанию: {}]: ",
        default_target.display()
    );

    let line = read_prompt_line(&mut stdin, &mut stdout, &prompt)?;
    let cleaned = clean_path_input(&line);
    match cleaned.is_empty() {
        true => Ok(default_target),
        false => Ok(resolve_output_path(input_path, Path::new(cleaned))),
    }
}

/// Очистка строки ввода от лишних пробелов и кавычек.
fn clean_path_input(raw: &str) -> &str {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|s| s.strip_suffix('\''))
        });

    match unquoted {
        Some(inner) => inner.trim(),
        None => trimmed,
    }
}

/// Валидация существования, типа и расширения markdown-файла.
fn validate_markdown_file(path: &Path) -> Result<(), ValidationError> {
    match path.as_os_str().is_empty() {
        true => return Err(ValidationError::Empty),
        false => {}
    }
    match path.exists() {
        false => return Err(ValidationError::NotFound(path.to_path_buf())),
        true => {}
    }
    match path.is_file() {
        false => return Err(ValidationError::NotAFile(path.to_path_buf())),
        true => {}
    }

    let is_markdown = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"));

    match is_markdown {
        true => Ok(()),
        false => Err(ValidationError::InvalidExtension(path.to_path_buf())),
    }
}

/// Разрешение выходного пути: если передан путь к директории (существующей или со слэшем),
/// сохраняет файл с именем исходного файла внутри этой директории.
fn resolve_output_path(input_path: &Path, output_target: &Path) -> PathBuf {
    let target_str = output_target.to_string_lossy();
    let is_dir = output_target.is_dir() || target_str.ends_with('/') || target_str.ends_with('\\');

    match is_dir {
        true => {
            let file_name = input_path
                .file_name()
                .unwrap_or_else(|| OsStr::new("out.md"));
            output_target.join(file_name)
        }
        false => output_target.to_path_buf(),
    }
}

/// Создание родительской директории для выходного файла при необходимости.
fn ensure_parent_dir(output_path: &Path) -> Result<(), String> {
    match output_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() && !parent.exists() => {
            fs::create_dir_all(parent)
                .map_err(|e| format!("не удалось создать директорию '{}': {e}", parent.display()))
        }
        _ => Ok(()),
    }
}

/// Запись очищенного текста в stdout.
fn write_to_stdout(content: &str) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(content.as_bytes())
        .map_err(|e| format!("ошибка записи в stdout: {e}"))
}

/// Чтение входного файла, очистка и запись в выходной файл.
fn run_file_to_file(input_path: &Path, output_path: &Path) -> Result<(), String> {
    let content = fs::read_to_string(input_path)
        .map_err(|e| format!("не удалось прочитать '{}': {e}", input_path.display()))?;

    let cleaned = strip_tool_blocks(&content);
    ensure_parent_dir(output_path)?;

    fs::write(output_path, &cleaned)
        .map_err(|e| format!("не удалось записать в '{}': {e}", output_path.display()))
}

/// Чтение файла и вывод очищенного контента в stdout.
fn run_file_to_stdout(input_path: &Path) -> Result<(), String> {
    let content = fs::read_to_string(input_path)
        .map_err(|e| format!("не удалось прочитать '{}': {e}", input_path.display()))?;

    let cleaned = strip_tool_blocks(&content);
    write_to_stdout(&cleaned)
}

/// Потоковая обработка из stdin в stdout.
fn run_pipe() -> Result<(), String> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("ошибка чтения из stdin: {e}"))?;

    let cleaned = strip_tool_blocks(&buf);
    write_to_stdout(&cleaned)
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
