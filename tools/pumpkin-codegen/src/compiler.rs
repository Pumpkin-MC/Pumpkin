//! The commands of the plugin API compiler, see `tools/pumpkin-api-compiler`.

use std::{error::Error, io::Write};

use pumpkin_api_compiler::{CURRENT, coverage, events, versions};

/// Runs a compiler command. Returns `false` if the arguments are not one.
pub fn run(arguments: &[String]) -> Result<bool, Box<dyn Error>> {
    if let Some(mode) = arguments
        .iter()
        .find(|argument| matches!(argument.as_str(), "event-coverage" | "event-coverage-check"))
    {
        if arguments.len() != 1 {
            return Err("event coverage must run on its own".into());
        }
        let check = mode == "event-coverage-check";
        let report = coverage::report(check)?;
        if !check {
            writeln!(std::io::stdout().lock(), "{report}")?;
        }
        return Ok(true);
    }
    if arguments.first().is_some_and(|argument| argument == "api") {
        versions::run(&arguments[1..])?;
        return Ok(true);
    }

    let resolved_ir = format!("event-ir-v{}", CURRENT.version);
    let Some(mode) = arguments.iter().find(|argument| {
        matches!(
            argument.as_str(),
            "event-ir" | "event-wit" | "event-wit-check" | "event-wit-sync"
        ) || argument.starts_with("event-ir-v")
    }) else {
        return Ok(false);
    };
    if arguments.len() != 1 {
        return Err(format!("{mode} cannot be combined with other outputs").into());
    }
    if mode.starts_with("event-ir-v") && *mode != resolved_ir {
        return Err(format!("unsupported event contract {mode}, use {resolved_ir}").into());
    }
    if matches!(mode.as_str(), "event-wit-check" | "event-wit-sync") {
        CURRENT.sync_events(mode == "event-wit-check")?;
        return Ok(true);
    }
    let events = events::collect()?;
    let mut out = std::io::stdout().lock();
    if mode == "event-wit" {
        out.write_all(CURRENT.render(&events)?.as_bytes())?;
        return Ok(true);
    }
    if *mode == resolved_ir {
        serde_json::to_writer_pretty(&mut out, &CURRENT.resolve(&events)?)?;
    } else {
        serde_json::to_writer_pretty(&mut out, &events)?;
    }
    writeln!(out)?;
    Ok(true)
}
