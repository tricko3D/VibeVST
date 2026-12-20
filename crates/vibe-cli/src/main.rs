use clap::{Parser, Subcommand};
use std::path::PathBuf;
use vibe_cli::RenderArgs;

#[derive(Parser)]
#[command(
    name = "vibe",
    version,
    about = "Check, test and render Vibe audio programs"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check types, units, rates and contracts
    Check {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Run test blocks and the generated sweep
    Test {
        file: PathBuf,
        #[arg(long)]
        json: bool,
        /// Rerun one sweep case by number
        #[arg(long)]
        case: Option<usize>,
        /// Skip the generated sweep and run only test blocks
        #[arg(long)]
        no_sweep: bool,
    },
    /// Render a program offline to a WAV file
    Render {
        file: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        midi: Option<PathBuf>,
        #[arg(long)]
        input: Option<PathBuf>,
        /// Generated input: sine:<freq>, noise, impulse, sweep or silence
        #[arg(long)]
        signal: Option<String>,
        /// A note as pitch:start:length:velocity, such as 60:0s:1s:0.8
        #[arg(long = "note")]
        notes: Vec<String>,
        /// A parameter value such as cutoff=800Hz
        #[arg(long = "param")]
        params: Vec<String>,
        #[arg(long)]
        rate: Option<f64>,
        #[arg(long)]
        seconds: Option<f64>,
        /// Check contracts and finite output while rendering
        #[arg(long)]
        checked: bool,
    },
    /// Print the compiled IR
    Ir { file: PathBuf },
}

fn main() {
    let cli = Cli::parse();
    let code = match cli.command {
        Command::Check { file, json } => vibe_cli::check(&file, json),
        Command::Test {
            file,
            json,
            case,
            no_sweep,
        } => vibe_cli::test(&file, json, case, !no_sweep),
        Command::Render {
            file,
            output,
            midi,
            input,
            signal,
            notes,
            params,
            rate,
            seconds,
            checked,
        } => vibe_cli::render(&RenderArgs {
            path: file,
            output,
            midi,
            input,
            signal,
            notes,
            params,
            rate,
            seconds,
            checked,
        }),
        Command::Ir { file } => vibe_cli::ir(&file),
    };
    std::process::exit(code);
}
