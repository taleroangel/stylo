use clap::Parser;

use stylo::{cli::Cli, logging};

fn main() {
    let cli = Cli::parse();

    if cli.help {
        if let Err(error) = stylo::cli::print_help(None) {
            eprintln!("error: {error:#}");
            std::process::exit(1);
        }
        return;
    }

    if let Err(error) = logging::setup_logger(cli.global.verbose) {
        eprintln!("error: failed to initialize logging: {error:#}");
        std::process::exit(1);
    }

    if let Err(error) = stylo::app::run(cli) {
        log::error!("{error:#}");
        std::process::exit(1);
    }
}
