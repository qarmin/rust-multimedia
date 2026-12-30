//! Logs go to standard error, standard output is for the tables and the protocol of the worker. The log file, when there is one, also
//! gets the debug messages.

use std::{io::IsTerminal, path::Path};

use handsome_logger::{
    ColorChoice, CombinedLogger, Config, ConfigBuilder, LevelFilter, RotationConfig, RotationType, TerminalMode,
    TimeFormat,
};

/// Progress and steps with the time, on standard error; the tables are plain `print!` output on standard output.
const FORMAT: &str = "[_time] [[_level]] [_msg]";

pub fn init(file: Option<&Path>, terminal_level: LevelFilter) {
    let colors = if std::io::stderr().is_terminal() {
        ColorChoice::Auto
    } else {
        ColorChoice::Never
    };
    let terminal = ConfigBuilder::new()
        .set_level(terminal_level)
        .set_format_text(FORMAT, None)
        .set_time_format(TimeFormat::TimeWithMicro, None)
        .build();
    let mut builder = CombinedLogger::builder().terminal_with(terminal, TerminalMode::Stderr, colors);
    if let Some(file) = file {
        let config: Config = ConfigBuilder::for_file()
            .set_level(LevelFilter::Debug)
            .set_format_text(FORMAT, None)
            .build();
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
