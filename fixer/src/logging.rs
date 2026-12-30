//! Logs go to standard error, standard output is for the tables and the protocol of the worker. The log file, when there is one, also
//! gets the debug messages.

use std::path::Path;

use handsome_logger::{
    ColorChoice, CombinedLogger, Config, ConfigBuilder, LevelFilter, RotationConfig, RotationType, TerminalMode,
};

/// `terminal_level` is `Off` for the programs whose terminal shows plain `println!` output, so no time stamps get into it.
pub fn init(file: Option<&Path>, terminal_level: LevelFilter) {
    let terminal = ConfigBuilder::new().set_level(terminal_level).build();
    let mut builder = CombinedLogger::builder().terminal_with(terminal, TerminalMode::Stderr, ColorChoice::Never);
    if let Some(file) = file {
        let config: Config = ConfigBuilder::for_file().set_level(LevelFilter::Debug).build();
        builder = builder
            .file(config, file, RotationConfig::new(RotationType::None))
            .fallback_to_terminal(true);
    }
    if let Err(error) = builder.init() {
        eprintln!("warning: no logger: {error}");
    }
}

/// The file logger buffers, and the process ends without a destructor running.
pub fn flush() {
    log::logger().flush();
}
