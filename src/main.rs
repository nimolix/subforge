use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use subforge::asr;
use subforge::cancel::Cancel;
use subforge::config::Config;
use subforge::processor::{Outcome, Processor, Report, find_videos};

/// Generate SRT subtitles for videos.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// YAML configuration file
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// error, warn, info, debug or trace
    #[arg(long, global = true)]
    log_level: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create subtitles for a folder of videos, or for one video
    Process(ProcessArgs),
    /// List speech recognition providers
    Providers,
    /// Show the settings in effect
    Config,
}

/// Exactly one of these.
#[derive(Args)]
#[group(required = true, multiple = false)]
struct Source {
    /// Folder of videos
    #[arg(long)]
    input: Option<PathBuf>,
    /// A single video
    #[arg(long)]
    file: Option<PathBuf>,
}

#[derive(Args)]
struct ProcessArgs {
    #[command(flatten)]
    source: Source,
    /// Include subfolders
    #[arg(long, conflicts_with = "file")]
    recursive: bool,
    /// Replace existing subtitles
    #[arg(long)]
    overwrite: bool,
    #[arg(long)]
    provider: Option<String>,
    /// Spoken language, such as en
    #[arg(long)]
    language: Option<String>,
    /// Videos to process at the same time
    #[arg(long)]
    concurrency: Option<usize>,
}

fn main() -> ExitCode {
    run(Cli::parse()).unwrap_or_else(|e| {
        eprintln!("error: {e:#}");
        ExitCode::from(2)
    })
}

fn run(cli: Cli) -> Result<ExitCode> {
    let mut config = Config::load(cli.config.as_deref())?;
    if let Some(level) = cli.log_level {
        config.log.level = level;
    }
    match cli.command {
        Command::Process(args) => process(config, args),
        Command::Providers => {
            for p in asr::PROVIDERS {
                let state = if p.available { "available" } else { "not implemented" };
                println!("{:<10} {:<16} {}", p.name, state, p.description);
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Config => {
            config.validate()?;
            print!("{}", serde_yaml_ng::to_string(&config)?);
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn process(mut config: Config, args: ProcessArgs) -> Result<ExitCode> {
    config.processing.recursive |= args.recursive;
    config.processing.overwrite |= args.overwrite;
    if let Some(v) = args.provider {
        config.transcription.provider = v;
    }
    if let Some(v) = args.language {
        config.transcription.language = v;
    }
    if let Some(v) = args.concurrency {
        config.processing.concurrency = v;
    }
    config.validate()?;
    start_logging(&config)?;

    let engine = asr::create(&config.transcription)?;
    let videos = match (args.source.input, args.source.file) {
        (Some(dir), _) => find_videos(&dir, config.processing.recursive)?,
        (_, Some(file)) => {
            ensure!(file.is_file(), "{} is not a file", file.display());
            ensure!(subforge::media::is_video(&file), "{} is not a supported video type", file.display());
            vec![file]
        }
        _ => unreachable!("clap requires one of them"),
    };
    if videos.is_empty() {
        println!("No videos found.");
        return Ok(ExitCode::SUCCESS);
    }

    let cancel = Cancel::default();
    let on_signal = cancel.clone();
    ctrlc::set_handler(move || {
        if on_signal.cancel() {
            std::process::exit(130); // second Ctrl-C: stop right now
        }
        eprintln!("Stopping; press Ctrl-C again to force.");
    })
    .context("cannot install the Ctrl-C handler")?;

    let reports = Processor::new(config, engine, cancel.clone()).run(&videos);
    Ok(summarise(&reports, cancel.is_cancelled()))
}

fn start_logging(config: &Config) -> Result<()> {
    use std::io::IsTerminal;
    let level: tracing::Level = config.log.level.parse()?;
    let log = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr);
    if config.log.format == "json" {
        log.json().init()
    } else {
        log.init()
    }
    Ok(())
}

fn summarise(reports: &[Report], cancelled: bool) -> ExitCode {
    let count = |f: fn(&Outcome) -> bool| reports.iter().filter(|r| f(&r.outcome)).count();
    let failed = count(|o| matches!(o, Outcome::Failed(_)));
    println!(
        "{} done, {} skipped, {} without speech, {} failed, {} cancelled",
        count(|o| matches!(o, Outcome::Done { .. })),
        count(|o| matches!(o, Outcome::Skipped)),
        count(|o| matches!(o, Outcome::NoSpeech)),
        failed,
        count(|o| matches!(o, Outcome::Cancelled)),
    );
    for r in reports {
        if let Outcome::Failed(e) = &r.outcome {
            println!("  failed: {}: {e}", r.video.display());
        }
    }
    if cancelled {
        ExitCode::from(130)
    } else if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accepts(line: &str) -> bool {
        Cli::try_parse_from(line.split(' ')).is_ok()
    }

    #[test]
    fn process_options_combine() {
        assert!(accepts("subforge process --input v --recursive --overwrite --provider tinyasr --language en"));
        assert!(accepts("subforge process --file a.mp4 --overwrite --concurrency 1 --config c.yaml"));
    }

    #[test]
    fn process_needs_exactly_one_source() {
        for bad in
            ["process", "process --recursive", "process --input v --file a.mp4", "process --file a.mp4 --recursive"]
        {
            assert!(!accepts(&format!("subforge {bad}")), "{bad}");
        }
    }
}
