use clap::{Parser, Subcommand};
use speek_core::config::{config_path, Config};
use speek_core::ipc::{self, ClientError, Command};
use speek_core::models::{discover, pick, project_models, search_paths, Pick};
use std::process::ExitCode;

/// Real-time offline speech-to-text that types what you say.
#[derive(Parser)]
#[command(name = "speek", version, about, arg_required_else_help = false)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start listening
    Start,
    /// Stop listening (finishes the current word)
    Stop,
    /// Toggle listening
    Toggle,
    /// Show daemon state and the last error
    Status,
    /// List models, or switch to NAME
    Model { name: Option<String> },
    /// Read or change the config file
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Manage start at login (off by default)
    Autostart { action: AutostartAction },
    /// Words speek got wrong, kept for fine-tuning
    Words {
        #[command(subcommand)]
        action: WordsCmd,
    },
    /// Quit the daemon
    Quit,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print one value, or the file path with no key
    Get { key: Option<String> },
    /// Set a value, e.g. `trigger.mode hold`
    Set { key: String, value: String },
}

#[derive(Subcommand)]
enum WordsCmd {
    /// Add one or more words
    Add {
        #[arg(required = true)]
        words: Vec<String>,
    },
    /// Print the list
    List,
}

#[derive(clap::ValueEnum, Clone)]
enum AutostartAction {
    On,
    Off,
    Status,
}

/// Send a command to the daemon and print its reply.
fn talk(cmd: Command) -> Result<(), String> {
    match ipc::send(&cmd) {
        Ok(r) if r.ok => {
            print!("{}", r.text);
            Ok(())
        }
        Ok(r) => Err(r.text),
        Err(ClientError::NotRunning) => Err("the daemon is not running (start it with `speek`)".into()),
        Err(ClientError::Other(e)) => Err(e),
    }
}

/// `speek` with no arguments: become the daemon (stays in the foreground).
fn exec_daemon() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let daemon = exe.with_file_name("speekd");
    let err = std::process::Command::new(&daemon).exec();
    Err(format!("cannot run {}: {err}", daemon.display()))
}

fn list_models_locally() -> Result<(), String> {
    let cfg = Config::load()?;
    let models = discover(&search_paths(&cfg, project_models()));
    if models.is_empty() {
        return Err("no models found in the configured model_paths".into());
    }
    let active = match pick(&models, &cfg.default_model) {
        Pick::Default(m) | Pick::Fallback(m) => Some(m.name.clone()),
        Pick::None => None,
    };
    println!("(daemon not running; * marks the model it would load)");
    for m in &models {
        let mark = if Some(&m.name) == active.as_ref() { "*" } else { " " };
        println!("{mark} {}  ({})", m.name, m.path.display());
    }
    Ok(())
}

fn autostart(action: AutostartAction) -> Result<(), String> {
    use speek_core::autostart as a;
    let dir = a::autostart_dir();
    match action {
        AutostartAction::On => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if !exe.with_file_name("speekd").is_file() {
                return Err(format!("speekd not found next to {}", exe.display()));
            }
            let path = a::enable(&dir, &exe)?;
            println!("autostart on ({})", path.display());
            if exe.components().any(|c| c.as_os_str() == "target") {
                println!("note: this is a development build; run ./install.sh first for a stable path");
            }
            Ok(())
        }
        AutostartAction::Off => {
            println!("{}", if a::disable(&dir)? { "autostart off" } else { "autostart was already off" });
            Ok(())
        }
        AutostartAction::Status => {
            match a::status(&dir)? {
                a::State::Off => println!("autostart: off"),
                a::State::On { exec } => {
                    println!("autostart: on ({})", exec.display());
                    if !exec.is_file() {
                        println!("warning: {} no longer exists; run `speek autostart on` again", exec.display());
                    }
                }
            }
            Ok(())
        }
    }
}

fn run(cmd: Option<Cmd>) -> Result<(), String> {
    match cmd {
        None => exec_daemon(),
        Some(Cmd::Start) => talk(Command::Start),
        Some(Cmd::Stop) => talk(Command::Stop),
        Some(Cmd::Toggle) => talk(Command::Toggle),
        Some(Cmd::Quit) => talk(Command::Quit),
        Some(Cmd::Status) => match ipc::send(&Command::Status) {
            Ok(r) if r.ok => {
                print!("{}", r.text);
                Ok(())
            }
            Ok(r) => Err(r.text),
            Err(ClientError::NotRunning) => {
                println!("state: not running");
                std::process::exit(3);
            }
            Err(ClientError::Other(e)) => Err(e),
        },
        Some(Cmd::Model { name: Some(n) }) => talk(Command::SwitchModel(n)),
        Some(Cmd::Model { name: None }) => match ipc::send(&Command::Models) {
            Ok(r) if r.ok => {
                print!("{}", r.text);
                Ok(())
            }
            Ok(r) => Err(r.text),
            Err(ClientError::NotRunning) => list_models_locally(),
            Err(ClientError::Other(e)) => Err(e),
        },
        Some(Cmd::Config { action }) => match action {
            ConfigCmd::Get { key: None } => {
                println!("{}", config_path().display());
                Ok(())
            }
            ConfigCmd::Get { key: Some(k) } => {
                println!("{}", Config::load()?.get(&k)?);
                Ok(())
            }
            ConfigCmd::Set { key, value } => {
                let mut c = Config::load()?;
                c.set(&key, &value)?;
                c.save()?;
                println!("saved; restart the daemon for it to take effect");
                Ok(())
            }
        },
        Some(Cmd::Autostart { action }) => autostart(action),
        Some(Cmd::Words { action: WordsCmd::Add { words } }) => {
            let added = speek_core::misheard::add(&words.join(" "))?;
            if added.is_empty() {
                println!("nothing new");
            } else {
                println!("added: {}", added.join(" "));
            }
            Ok(())
        }
        Some(Cmd::Words { action: WordsCmd::List }) => {
            speek_core::misheard::list()?.iter().for_each(|w| println!("{w}"));
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli.cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("speek: {e}");
            ExitCode::FAILURE
        }
    }
}
