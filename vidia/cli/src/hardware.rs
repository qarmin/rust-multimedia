use std::{
    error::Error,
    io::{self, Write},
    process::ExitCode,
};

use vidia::codecs::hardware;

pub(crate) fn run() -> Result<ExitCode, Box<dyn Error>> {
    let mut out = io::stdout().lock();
    for probe in hardware::probe() {
        let devices = match probe.devices {
            Ok(devices) => devices,
            Err(reason) => {
                writeln!(out, "{}: {reason}", probe.backend)?;
                continue;
            }
        };
        for device in devices {
            writeln!(out, "{}: {} ({})", probe.backend, device.name, device.driver)?;
            let decodes = device.decodes.into_iter().map(|ability| ("decodes", ability));
            let encodes = device.encodes.into_iter().map(|ability| ("encodes", ability));
            for (verb, ability) in decodes.chain(encodes) {
                let size = ability
                    .largest
                    .map_or_else(String::new, |(width, height)| format!(", up to {width}x{height}"));
                writeln!(out, "  {verb} {} of {} bits{size}", ability.codec, ability.bit_depth)?;
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
