use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};
use contextor::{ContextorError, InputFormat, OutputOptions, ProcessResult, process_content};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, ErrorKind::UnexpectedEof, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// CLI format selector mapped onto library `InputFormat`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum FormatArg {
    #[default]
    Auto,
    Markdown,
    Omp,
    #[value(name = "ai-studio")]
    AiStudio,
}

impl From<FormatArg> for InputFormat {
    fn from(arg: FormatArg) -> Self {
        match arg {
            FormatArg::Auto => InputFormat::Auto,
            FormatArg::Markdown => InputFormat::Markdown,
            FormatArg::Omp => InputFormat::Omp,
            FormatArg::AiStudio => InputFormat::AiStudio,
        }
    }
}

/// Unified CLI arguments compatible with classic `contextor`, `contextor_omp`, and `ai_studio_contextor`.
#[derive(Debug, Parser)]
#[command(
    name = "contextor",
    version,
    about = "Extracts clean conversation context from Markdown transcripts, OMP dumps, and Google AI Studio JSON",
    long_about = "Auto-detects and cleans Markdown transcripts, OMP (oh-my-pi) chat dumps, and Google AI Studio JSON exports. Grounding web link lists from AI Studio are always omitted."
)]
struct Cli {
    /// Input file path (use '-' for stdin; omit in a terminal for interactive mode)
    #[arg(value_name = "INPUT")]
    input: Option<PathBuf>,

    /// Output file or directory path (defaults to stdout)
    #[arg(value_name = "OUTPUT")]
    output: Option<PathBuf>,

    /// Input file path (alternative to positional argument)
    #[arg(short = 'i', long = "input", value_name = "FILE")]
    input_flag: Option<PathBuf>,

    /// Output file or directory path (alternative to positional argument)
    #[arg(short = 'o', long = "output", value_name = "PATH")]
    output_flag: Option<PathBuf>,

    /// Force input format instead of auto-detection
    #[arg(short = 'f', long = "format", value_enum, default_value_t = FormatArg::Auto)]
    format: FormatArg,

    /// Strip timestamps and metadata from OMP role headers
    #[arg(short = 's', long = "strip-timestamps")]
    strip_timestamps: bool,

    /// Merge consecutive messages from the same speaker (OMP)
    #[arg(short = 'm', long = "merge-consecutive")]
    merge_consecutive: bool,

    /// Omit role headers completely
    #[arg(long = "no-headers")]
    no_headers: bool,

    /// Print extraction summary statistics to stderr
    #[arg(short = 'v', long = "verbose")]
    verbose: bool,
}

/// Execution mode resolved from parsed CLI arguments.
enum RunMode {
    Interactive,
    Pipe,
    FileToStdout { input: PathBuf },
    FileToFile { input: PathBuf, output: PathBuf },
}

fn is_stdin_marker(path: &Path) -> bool {
    path.as_os_str() == OsStr::new("-")
}

fn resolve_run_mode(input: Option<PathBuf>, output: Option<PathBuf>) -> Result<RunMode> {
    match (input, output) {
        (Some(path), output_opt) => match is_stdin_marker(&path) {
            true => match output_opt {
                Some(_) => Err(anyhow::anyhow!(
                    "cannot combine stdin '-' with an output path"
                )),
                None => Ok(RunMode::Pipe),
            },
            false => {
                validate_input_file(&path)?;
                match output_opt {
                    Some(target) => Ok(RunMode::FileToFile {
                        output: resolve_output_path(&path, &target),
                        input: path,
                    }),
                    None => Ok(RunMode::FileToStdout { input: path }),
                }
            }
        },
        (None, Some(_)) => Err(anyhow::anyhow!(
            "flag -o (--output) requires an input file path"
        )),
        (None, None) => match io::stdin().is_terminal() {
            true => Ok(RunMode::Interactive),
            false => Ok(RunMode::Pipe),
        },
    }
}

fn validate_input_file(path: &Path) -> std::result::Result<(), ContextorError> {
    match path.as_os_str().is_empty() {
        true => Err(ContextorError::EmptyPath),
        false => match path.exists() {
            false => Err(ContextorError::FileNotFound(path.to_path_buf())),
            true => match path.is_file() {
                false => Err(ContextorError::NotAFile(path.to_path_buf())),
                true => match has_supported_extension(path) {
                    true => Ok(()),
                    false => Err(ContextorError::InvalidExtension(path.to_path_buf())),
                },
            },
        },
    }
}

fn has_supported_extension(path: &Path) -> bool {
    path.extension().and_then(OsStr::to_str).is_some_and(|ext| {
        ext.eq_ignore_ascii_case("md")
            || ext.eq_ignore_ascii_case("markdown")
            || ext.eq_ignore_ascii_case("json")
    })
}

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

fn default_output_target(input_path: &Path) -> PathBuf {
    let stem = input_path
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("out");
    let default_name = format!("{stem}_clean.md");
    match input_path.parent() {
        Some(parent) => match parent.as_os_str().is_empty() {
            true => PathBuf::from(&default_name),
            false => parent.join(&default_name),
        },
        None => PathBuf::from(&default_name),
    }
}

fn ensure_parent_dir(output_path: &Path) -> Result<()> {
    match output_path.parent() {
        Some(parent) => match !parent.as_os_str().is_empty() && !parent.exists() {
            true => fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory '{}'", parent.display())),
            false => Ok(()),
        },
        None => Ok(()),
    }
}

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

fn read_prompt_line(
    stdin: &mut io::StdinLock<'_>,
    stdout: &mut io::Stdout,
    prompt: &str,
) -> io::Result<String> {
    print!("{prompt}");
    stdout.flush()?;
    let mut line = String::new();
    match stdin.read_line(&mut line)? {
        0 => Err(io::Error::new(UnexpectedEof, "input interrupted")),
        _ => Ok(line),
    }
}

fn prompt_input_file() -> io::Result<PathBuf> {
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout();
    let mut selected: Option<PathBuf> = None;

    while selected.is_none() {
        let line = read_prompt_line(
            &mut stdin,
            &mut stdout,
            "Введите путь к входному файлу (.md / .markdown / .json): ",
        )?;
        let cleaned = clean_path_input(&line);
        match cleaned.is_empty() {
            true => println!("  [!] Путь не может быть пустым. Попробуйте снова.\n"),
            false => {
                let candidate = PathBuf::from(cleaned);
                match validate_input_file(&candidate) {
                    Ok(()) => selected = Some(candidate),
                    Err(err) => println!("  [!] Ошибка: {err}. Попробуйте снова.\n"),
                }
            }
        }
    }

    Ok(selected.expect("loop exits only when a valid path is chosen"))
}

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

fn write_to_stdout(content: &str) -> Result<()> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(content.as_bytes())
        .context("failed to write output to stdout")
}

fn log_stats(result: &ProcessResult, verbose: bool) {
    match verbose {
        false => (),
        true => eprintln!(
            "Format: {} | turns: {} (user: {}, assistant: {}) | bytes: {}",
            result.stats.format,
            result.stats.total_turns,
            result.stats.user_turns,
            result.stats.assistant_turns,
            result.output.len()
        ),
    }
}

fn run_file_to_file(
    input_path: &Path,
    output_path: &Path,
    options: &OutputOptions,
    verbose: bool,
) -> Result<()> {
    let content = fs::read_to_string(input_path)
        .with_context(|| format!("failed to read '{}'", input_path.display()))?;
    let result = process_content(&content, Some(input_path), options)?;
    ensure_parent_dir(output_path)?;
    fs::write(output_path, &result.output)
        .with_context(|| format!("failed to write '{}'", output_path.display()))?;
    log_stats(&result, verbose);
    Ok(())
}

fn run_file_to_stdout(input_path: &Path, options: &OutputOptions, verbose: bool) -> Result<()> {
    let content = fs::read_to_string(input_path)
        .with_context(|| format!("failed to read '{}'", input_path.display()))?;
    let result = process_content(&content, Some(input_path), options)?;
    log_stats(&result, verbose);
    write_to_stdout(&result.output)
}

fn run_pipe(options: &OutputOptions, verbose: bool) -> Result<()> {
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .context("failed to read from stdin")?;
    let result = process_content(&buf, None, options)?;
    log_stats(&result, verbose);
    write_to_stdout(&result.output)
}

fn run_interactive(options: &OutputOptions, verbose: bool) -> Result<()> {
    println!(
        "=== Contextor: извлечение чистого контекста (.md / OMP / Google AI Studio JSON) ===\n"
    );
    let input_path = prompt_input_file().context("failed to read input file path")?;
    let output_path = prompt_output_path(&input_path).context("failed to read output path")?;
    println!("\nОбработка файла '{}'...", input_path.display());
    run_file_to_file(&input_path, &output_path, options, verbose)?;
    println!("Готово! Результат сохранен в: {}", output_path.display());
    Ok(())
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let input = cli.input_flag.or(cli.input);
    let output = cli.output_flag.or(cli.output);
    let mode = resolve_run_mode(input, output)?;
    let options = OutputOptions {
        format: cli.format.into(),
        strip_timestamps: cli.strip_timestamps,
        merge_consecutive: cli.merge_consecutive,
        no_headers: cli.no_headers,
    };

    match mode {
        RunMode::Interactive => run_interactive(&options, cli.verbose),
        RunMode::Pipe => run_pipe(&options, cli.verbose),
        RunMode::FileToStdout { input } => run_file_to_stdout(&input, &options, cli.verbose),
        RunMode::FileToFile { input, output } => {
            run_file_to_file(&input, &output, &options, cli.verbose)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Ошибка: {err:#}");
            ExitCode::FAILURE
        }
    }
}
