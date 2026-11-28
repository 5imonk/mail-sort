mod config;
mod decide;
mod folders;
mod imap_session;
mod mailmsg;
mod ollama;
mod pipeline;
mod rules;
mod state;
mod utf7;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "mail-sort",
    about = "Sortiert Mails per IMAP. Regeln zuerst, sonst ein lokales Ollama-Modell.",
    version
)]
struct Cli {
    /// Verzeichnis mit config.toml und den übrigen Dateien.
    #[arg(long, global = true, default_value = ".")]
    config_dir: PathBuf,
    /// Mails wirklich verschieben. Ohne diese Option nur Dry-Run.
    #[arg(long)]
    apply: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Ordner- und Regelentwürfe aus einer Stichprobe schreiben.
    Suggest,
    /// Fehlende Ordner aus categories.toml auf dem Server anlegen.
    #[command(name = "init-folders")]
    InitFolders,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(err) = dispatch(cli) {
        eprintln!("Fehler: {err:#}");
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn dispatch(cli: Cli) -> Result<()> {
    match cli.command {
        Some(Command::Suggest) => {
            if cli.apply {
                bail!("suggest verschiebt nichts. --apply gehört nicht dazu");
            }
            pipeline::suggest(&cli.config_dir)
        }
        Some(Command::InitFolders) => {
            if cli.apply {
                bail!("init-folders legt nur Ordner an. --apply gehört nicht dazu");
            }
            pipeline::init_folders(&cli.config_dir)
        }
        None => pipeline::sort(&cli.config_dir, cli.apply),
    }
}
