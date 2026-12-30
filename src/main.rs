mod a11y;
mod account;
mod agent;
mod app;
mod bench;
mod daemon;
mod dsl;
#[cfg(feature = "voice")]
mod echo;
mod eyes;
mod guard;
mod hands;
#[cfg(feature = "voice")]
mod headset;
mod hypr;
mod llm;
mod learn;
mod log;
mod mic;
mod omarchy;
mod open;
mod panel;
mod plugin;
mod prompt;
mod providers;
mod readonly;
mod reflex;
mod sounds;
mod settings;
mod setup;
mod ui;
mod voice;

/// Print timings when the daemon runs with `--verbose`. What's typed or read
/// goes in too, so it's off unless asked for.
pub static VERBOSE: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        if let Some(start) = $crate::VERBOSE.get() {
            eprintln!("{:9.3} {}", start.elapsed().as_secs_f64(), format!($($arg)*));
        }
    };
}

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;

/// Say or type what should happen, and it happens on your Omarchy desktop.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the handsfree window (also what plain `handsfree` does)
    App,
    /// Read your config, pick a free shortcut and add handsfree to Hyprland
    Setup {
        /// Use this shortcut, e.g. "SUPER + D"
        #[arg(long)]
        key: Option<String>,
        /// Take the shortcut over if something else uses it
        #[arg(long, requires = "key")]
        replace: bool,
        /// Show what would change without changing it
        #[arg(long)]
        dry_run: bool,
        /// Also download the speech models (145 MB) so you can talk to it
        #[arg(long)]
        voice: bool,
        /// Leave your browser's flags alone; pages are then read from pictures, which is slower
        #[arg(long)]
        no_browser: bool,
    },
    /// Take handsfree out of your Hyprland config
    Uninstall,
    /// Run in the background (Hyprland starts this for you after setup)
    Daemon {
        /// Print what happens and how long it takes, including what's on screen
        #[arg(long)]
        verbose: bool,
    },
    /// Open the bar, or close it and stop what handsfree is doing
    Toggle,
    /// Stop what handsfree is doing
    Stop,
    /// Carry out a request and wait for it to finish
    Run { request: Vec<String> },
    /// Show what handsfree read from your config
    Config {
        /// Only lines with all of these words
        filter: Vec<String>,
        /// Open it in the bar instead
        #[arg(long)]
        bar: bool,
        /// Have the running handsfree read the files again
        #[arg(long)]
        reload: bool,
        #[arg(long)]
        json: bool,
    },
    /// Is it running?
    Status,
    /// Time each part on this machine
    Bench {
        /// Time the model too, with 5 short requests
        #[arg(long)]
        model: bool,
    },
}

fn main() -> Result<()> {
    // Rust ignores SIGPIPE, which turns `handsfree config | head` into a crash.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let command = Cli::parse().command.unwrap_or(Command::App);
    if matches!(command, Command::Daemon { .. } | Command::App) {
        // A dropped connection has to be an error there, not a silent death.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    }
    match command {
        Command::App => app::run(),
        Command::Setup { key, replace, dry_run, voice, no_browser } => {
            setup::run(setup::Options { key, replace, dry_run, voice, browser: !no_browser })
        }
        Command::Uninstall => setup::uninstall(),
        Command::Config { filter, bar: false, reload: false, json } => {
            let desktop = omarchy::config::read()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&panel::json(&desktop))?);
            } else {
                print!("{}", panel::text(&panel::build(&desktop, &settings::Settings::load()?), &filter.join(" ")));
            }
            Ok(())
        }
        other => tokio::runtime::Builder::new_multi_thread().worker_threads(3).enable_all().build()?.block_on(talk(other)),
    }
}

async fn talk(command: Command) -> Result<()> {
    let said = match command {
        Command::Daemon { verbose } => {
            if verbose {
                VERBOSE.get_or_init(std::time::Instant::now);
            }
            return daemon::main().await;
        }
        Command::Bench { model } => return bench::run(model).await,
        Command::Toggle => daemon::ask(json!({"cmd": "toggle"})).await?,
        Command::Stop => daemon::ask(json!({"cmd": "stop"})).await?,
        Command::Run { request } => daemon::ask(json!({"cmd": "run", "text": request.join(" ")})).await?,
        Command::Config { reload: true, .. } => daemon::ask(json!({"cmd": "reload"})).await?,
        Command::Config { .. } => daemon::ask(json!({"cmd": "config"})).await?,
        _ => daemon::ask(json!({"cmd": "status"})).await?,
    };
    if !said.is_empty() {
        println!("{said}");
    }
    Ok(())
}
