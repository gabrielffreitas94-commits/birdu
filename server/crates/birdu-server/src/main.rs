//! CLI entry point for the authoritative Birdu multiplayer server.

pub mod net;
pub mod store;
pub mod world_state;

use std::path::PathBuf;
use std::process::ExitCode;

use world_state::ServerConfig;

fn usage() -> &'static str {
    "Usage: birdu-server [--port <u16>] [--db <path>] [--static-dir <path>] [--seed <u64>] [--dev-commands]"
}

fn next_arg_value<I>(iter: &mut I, flag: &str, inline: Option<String>) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    if let Some(val) = inline {
        return Ok(val);
    }
    iter.next()
        .ok_or_else(|| format!("missing value for {flag}\n{}", usage()))
}

fn parse_args<I>(args: I) -> Result<Option<ServerConfig>, String>
where
    I: IntoIterator<Item = String>,
{
    let mut config = ServerConfig::default();
    let mut iter = args.into_iter();
    let _program = iter.next();

    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((k, v)) => (k, Some(v.to_string())),
            None => (arg.as_str(), None),
        };
        match flag {
            "-h" | "--help" => return Ok(None),
            "--port" => {
                let raw = next_arg_value(&mut iter, "--port", inline)?;
                config.port = raw
                    .parse::<u16>()
                    .map_err(|e| format!("invalid --port '{raw}': {e}"))?;
            }
            "--db" => {
                let raw = next_arg_value(&mut iter, "--db", inline)?;
                config.db_path = PathBuf::from(raw);
            }
            "--static-dir" => {
                let raw = next_arg_value(&mut iter, "--static-dir", inline)?;
                config.static_dir = Some(PathBuf::from(raw));
            }
            "--seed" => {
                let raw = next_arg_value(&mut iter, "--seed", inline)?;
                config.seed = raw
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --seed '{raw}': {e}"))?;
            }
            "--dev-commands" => {
                if inline.is_some() {
                    return Err(format!("--dev-commands does not take a value\n{}", usage()));
                }
                config.dev_commands = true;
            }
            other => {
                return Err(format!("unknown argument '{other}'\n{}", usage()));
            }
        }
    }

    Ok(Some(config))
}

#[tokio::main]
async fn main() -> ExitCode {
    let config = match parse_args(std::env::args()) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let shutdown = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            eprintln!("failed to listen for Ctrl+C signal: {err}");
        }
    };

    match net::run_server(config, shutdown).await {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("server error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_uses_defaults_and_parses_overrides() {
        let default_cfg = parse_args(["birdu-server".to_string()])
            .expect("defaults parse")
            .expect("not help");
        assert_eq!(default_cfg, ServerConfig::default());
        assert_eq!(default_cfg.port, 7770);
        assert_eq!(default_cfg.db_path, PathBuf::from("data/world.db"));
        assert_eq!(default_cfg.static_dir, None);
        assert_eq!(default_cfg.seed, 42);
        assert!(!default_cfg.dev_commands);

        let custom_cfg = parse_args([
            "birdu-server".to_string(),
            "--port".to_string(),
            "8080".to_string(),
            "--db=custom/world.sqlite".to_string(),
            "--static-dir".to_string(),
            "client/dist".to_string(),
            "--seed".to_string(),
            "12345".to_string(),
            "--dev-commands".to_string(),
        ])
        .expect("custom args parse")
        .expect("not help");
        assert_eq!(custom_cfg.port, 8080);
        assert_eq!(custom_cfg.db_path, PathBuf::from("custom/world.sqlite"));
        assert_eq!(custom_cfg.static_dir, Some(PathBuf::from("client/dist")));
        assert_eq!(custom_cfg.seed, 12345);
        assert!(custom_cfg.dev_commands);

        assert_eq!(
            parse_args(["birdu-server".to_string(), "--help".to_string()]),
            Ok(None)
        );
        assert!(parse_args(["birdu-server".to_string(), "--unknown".to_string()]).is_err());
        assert!(parse_args(["birdu-server".to_string(), "--port".to_string()]).is_err());
    }
}
