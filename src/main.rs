mod config;
mod daemon;
mod db;
mod dex;
mod engine;
mod gui;
mod hedge;
mod nonkyc;
mod quote;
mod report;
mod rpc;
mod swap;
mod take;
mod wallet;

use anyhow::{Context, Result, bail};
use engine::Command;
use std::path::PathBuf;

const USAGE: &str = "usage: mmnode [--headless] [--quote] [--accept-exposure] [--data-dir <path>]\n  --quote  start with quoting switched on; this places real orders\n  --accept-exposure  count unhedged exposure afresh from now, as switching quoting on in the window does when it\n                     is past its limit. A restart alone does not: that may happen with nobody watching\n  The wallet password is read from the environment variable MM_WALLET_PASSWORD. The window asks for it if unset.";

fn main() -> Result<()> {
    let mut headless = false;
    let mut quote = false;
    let mut accept_exposure = false;
    let mut data_dir = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--quote" => quote = true,
            "--accept-exposure" => accept_exposure = true,
            "--data-dir" => data_dir = Some(PathBuf::from(args.next().context(USAGE)?)),
            _ => bail!("unknown argument {arg}\n{USAGE}"),
        }
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Everything the node owns lives in this one directory: config, database, wallet file and wallet log.
    let data_dir = match data_dir {
        Some(dir) => dir,
        None => dirs::data_dir()
            .context("this system has no per-user data directory, pass --data-dir")?
            .join("mmnode"),
    };
    if !data_dir.exists() {
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating {}", data_dir.display()))?;
        // Keeps other OS users away from the wallet file and, later, the exchange API keys in the config.
        #[cfg(unix)]
        std::fs::set_permissions(
            &data_dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )?;
    }
    let config_file = data_dir.join("config.toml");
    let config = config::load(&config_file)?;
    let db = db::open(&data_dir.join(db::FILE))?;
    if accept_exposure {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        db::set_exposure_since(&db, now)?;
        log::warn!("unhedged exposure accepted from the command line, counting afresh from now");
    }
    let password = std::env::var("MM_WALLET_PASSWORD").ok();
    let wallet_file = data_dir.join("main.wallet");

    // Ctrl-C and the window's close button end the run the same way, through the engine's inbox.
    let (commands, inbox) = std::sync::mpsc::channel();
    ctrlc::set_handler({
        let commands = commands.clone();
        move || {
            let _ = commands.send(Command::Stop);
        }
    })?;
    if headless {
        let password = password.context(
            "set MM_WALLET_PASSWORD to the wallet's password; without --headless a window asks for it",
        )?;
        engine::run(
            config,
            &config_file,
            &wallet_file,
            &password,
            db,
            quote,
            &inbox,
            &|_| {},
            &|_| {}, // the log says what the start is doing
        )
    } else {
        gui::run(
            config,
            config_file,
            wallet_file,
            password,
            db,
            quote,
            commands,
            inbox,
        )
    }
}
