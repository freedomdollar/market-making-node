use crate::rpc;
use crate::swap::Proposal;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Asset ID of ZANO itself, the chain's native coin.
pub const ZANO: &str = "d6329b5b1f7c0805b5c345f4957554002a2f557845f64d7645dae0e051a6498a";
/// ZANO's atomic unit is 10^-12.
pub const ZANO_DECIMALS: u32 = 12;

/// A simplewallet child process serving one wallet file over JSON-RPC on localhost. Dropping it saves the wallet
/// and stops the process.
pub struct Wallet {
    child: Child,
    url: String,
    jwt_secret: String,
}

#[derive(Deserialize, Debug)]
pub struct Balance {
    pub asset_info: AssetInfo,
    /// Atomic units, like every amount the wallet reports. Includes what is still locked after a recent transfer.
    pub total: u64,
    /// What can be spent right now.
    pub unlocked: u64,
    /// Seen on its way in, not yet in a block.
    #[serde(default)]
    pub awaiting_in: u64,
}

#[derive(Deserialize, Debug)]
pub struct AssetInfo {
    pub asset_id: String,
    pub decimal_point: u32,
    #[serde(default)]
    pub ticker: String,
    #[serde(default)]
    pub full_name: String,
}

/// One transaction of the wallet, as its history lists it.
#[derive(Deserialize, Debug, Clone)]
pub struct Transfer {
    pub tx_hash: String,
    /// The block it is in. Zero while it waits for one.
    #[serde(default)]
    pub height: u64,
    /// Unix seconds.
    pub timestamp: i64,
    /// What the wallet's own window would call it. 4 is the registration of an alias.
    #[serde(default)]
    pub tx_type: u32,
    #[serde(default)]
    pub is_mining: bool,
    /// What it changed in the wallet, per asset. What went out includes the network fee.
    #[serde(default)]
    pub subtransfers: Vec<Subtransfer>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Subtransfer {
    pub amount: u64,
    pub asset_id: String,
    pub is_income: bool,
}

/// Without --log-file simplewallet logs into the directory of its own binary.
fn log_option(file: &Path) -> String {
    format!("--log-file={}", file.with_extension("log").display())
}

/// Creates a new wallet in `file`, which must not exist yet.
pub fn create(simplewallet: &Path, file: &Path, password: &str, daemon_url: &str) -> Result<()> {
    let generate = format!("--generate-new-wallet={}", file.display());
    let daemon = format!("--daemon-address={daemon_url}");
    // The exit code is useless here: it is 1 even when the wallet was created.
    spawn(
        simplewallet,
        password,
        &[&generate, &daemon, &log_option(file), "--no-refresh"],
    )?
    .wait()?;
    ensure!(
        file.exists(),
        "simplewallet did not create {} (it refuses weak passwords)",
        file.display()
    );
    log::info!("created a new wallet in {}", file.display());
    Ok(())
}

/// Checks that `password` opens the wallet in `file`, without a node and without leaving anything running.
pub fn check_password(simplewallet: &Path, file: &Path, password: &str) -> Result<()> {
    let wallet = format!("--wallet-file={}", file.display());
    // Opens the wallet offline, prints its address and exits; a wallet that does not open exits with an error.
    let opened = spawn(
        simplewallet,
        password,
        &[
            &wallet,
            "--offline-mode",
            "--no-refresh",
            "--command=address",
            &log_option(file),
        ],
    )?
    .wait()?;
    ensure!(opened.success(), "that password does not open the wallet");
    Ok(())
}

impl Wallet {
    /// Starts simplewallet on `file`, creating a new wallet there if the file does not exist, and returns once its
    /// RPC answers.
    pub fn start(
        simplewallet: &Path,
        file: &Path,
        password: &str,
        daemon_url: &str,
    ) -> Result<Wallet> {
        let daemon = format!("--daemon-address={daemon_url}");
        let log_file = file.with_extension("log");
        let log = log_option(file);
        if !file.exists() {
            create(simplewallet, file, password, daemon_url)?;
        }

        // Asking the OS for a free port and handing it on leaves a tiny window for another process to take it.
        // simplewallet then fails to bind and the wait below reports it.
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        // shortcut: the secret is on the command line, where other OS users on this machine can read it. Fine on a
        // single-user machine; simplewallet has no other way to take it, so a shared host needs a private PID view.
        let jwt_secret = rpc::random_hex();
        let child = spawn(
            simplewallet,
            password,
            &[
                &format!("--wallet-file={}", file.display()),
                &daemon,
                "--rpc-bind-ip=127.0.0.1",
                &format!("--rpc-bind-port={port}"),
                &format!("--jwt-secret={jwt_secret}"),
                &log,
                "--log-level=0",
            ],
        )?;
        let mut wallet = Wallet {
            child,
            url: format!("http://127.0.0.1:{port}"),
            jwt_secret,
        };
        let started = Instant::now();
        loop {
            if let Some(status) = wallet.child.try_wait()? {
                bail!(
                    "simplewallet stopped on startup ({status}); wrong password? See {}",
                    log_file.display()
                );
            }
            match wallet.address() {
                Ok(_) => return Ok(wallet),
                Err(error) if started.elapsed() > Duration::from_secs(60) => {
                    return Err(error.context(format!(
                        "simplewallet RPC not usable after 60 s, see {}",
                        log_file.display()
                    )));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }

    /// Errors if the process is gone. Nothing restarts it: without a wallet the node must stop, not limp on.
    pub fn check_alive(&mut self) -> Result<()> {
        match self.child.try_wait()? {
            Some(status) => bail!("simplewallet stopped unexpectedly ({status})"),
            None => Ok(()),
        }
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        rpc::call(&self.url, method, params, Some(&self.jwt_secret))
    }

    pub fn address(&self) -> Result<String> {
        let reply = self.call("getaddress", json!({}))?;
        Ok(reply["address"]
            .as_str()
            .context("getaddress reply has no address")?
            .to_owned())
    }

    /// One entry per asset the wallet holds or has whitelisted. ZANO is always present.
    pub fn balances(&self) -> Result<Vec<Balance>> {
        Ok(serde_json::from_value(
            self.call("getbalance", json!({}))?["balances"].take(),
        )?)
    }

    /// The wallet's newest `count` transactions, newest first, and how many it has in all.
    pub fn history(&self, count: usize) -> Result<(Vec<Transfer>, usize)> {
        let params = json!({"offset": 0, "count": count, "order": "FROM_END_TO_BEGIN",
            "exclude_mining_txs": false, "exclude_unconfirmed": false, "update_provision_info": false});
        let mut reply = self.call("get_recent_txs_and_info2", params)?;
        let total = reply["total_transfers"].as_u64().unwrap_or(0) as usize;
        // A wallet without transactions leaves the list out altogether.
        let transfers = match reply["transfers"].take() {
            serde_json::Value::Null => Vec::new(),
            transfers => serde_json::from_value(transfers)?,
        };
        Ok((transfers, total))
    }

    /// The block height the wallet has scanned up to.
    pub fn height(&self) -> Result<u64> {
        self.call("get_wallet_info", json!({}))?["current_height"]
            .as_u64()
            .context("get_wallet_info reply has no current_height")
    }

    /// Registers `alias` on the chain for `address`, which must be this wallet's. This spends ZANO for good: the
    /// alias fee is burned and the network fee paid, see `daemon::alias_cost`. Returns the transaction's ID.
    pub fn register_alias(&self, address: &str, alias: &str) -> Result<String> {
        let details = json!({"address": address, "alias": alias, "comment": ""});
        let reply = self.call("register_alias", json!({"al": details}))?;
        Ok(reply["tx_id"]
            .as_str()
            .context("register_alias reply has no tx_id")?
            .to_owned())
    }

    /// Signs `message` with the wallet's spend key. Returns the signature and the public key it verifies against.
    pub fn sign(&self, message: &str) -> Result<(String, String)> {
        let reply = self.call("sign_message", json!({"buff": STANDARD.encode(message)}))?;
        let field = |name: &str| {
            let value = reply[name]
                .as_str()
                .with_context(|| format!("sign_message reply has no {name}"))?;
            anyhow::Ok(value.to_owned())
        };
        Ok((field("sig")?, field("pkey")?))
    }
}

/// The two wallet calls a swap takes. A trait so that the engine's handling of swaps can be tested without a
/// real wallet behind it.
pub trait SwapWallet {
    /// What a swap proposal would do if accepted, read from the proposed transaction itself.
    fn swap_info(&self, proposal_hex: &str) -> Result<Proposal>;
    /// Signs the proposed swap and sends it to the network. It cannot be undone. Returns the transaction's ID.
    fn accept_swap(&self, proposal_hex: &str) -> Result<String>;
    /// Makes a swap proposal for the wallet at `to`: we give `give` and get `get`, each an asset ID and an amount
    /// in atomic units, and pay `fee`. Returns it as hex for them to accept.
    ///
    /// A proposal has no expiry and the wallet cannot take it back: whoever holds it can complete the swap for
    /// as long as the wallet has not spent the outputs it was built from. Ours travel through Zano Trade, which
    /// stops handing one out once its transaction there is cancelled, so only an owner who fetched it before
    /// that still holds it.
    fn propose_swap(
        &self,
        to: &str,
        give: (&str, u64),
        get: (&str, u64),
        fee: u64,
    ) -> Result<String>;
    /// The wallet's newest `count` transactions, newest first, the unconfirmed among them.
    fn recent(&self, count: usize) -> Result<Vec<Transfer>>;
}

impl SwapWallet for Wallet {
    fn swap_info(&self, proposal_hex: &str) -> Result<Proposal> {
        let mut reply = self.call(
            "ionic_swap_get_proposal_info",
            json!({"hex_raw_proposal": proposal_hex}),
        )?;
        serde_json::from_value(reply["proposal"].take())
            .context("ionic_swap_get_proposal_info reply")
    }

    fn propose_swap(
        &self,
        to: &str,
        give: (&str, u64),
        get: (&str, u64),
        fee: u64,
    ) -> Result<String> {
        let funds =
            |(asset_id, amount): (&str, u64)| json!([{"asset_id": asset_id, "amount": amount}]);
        let proposal =
            json!({"fee_paid_by_a": fee, "to_finalizer": funds(give), "to_initiator": funds(get)});
        let reply = self.call(
            "ionic_swap_generate_proposal",
            json!({"destination_address": to, "proposal": proposal}),
        )?;
        Ok(reply["hex_raw_proposal"]
            .as_str()
            .filter(|hex| !hex.is_empty())
            .context("ionic_swap_generate_proposal reply has no proposal")?
            .to_owned())
    }

    fn recent(&self, count: usize) -> Result<Vec<Transfer>> {
        Ok(self.history(count)?.0)
    }

    fn accept_swap(&self, proposal_hex: &str) -> Result<String> {
        let reply = self.call(
            "ionic_swap_accept_proposal",
            json!({"hex_raw_proposal": proposal_hex}),
        )?;
        Ok(reply["result_tx_id"]
            .as_str()
            .context("ionic_swap_accept_proposal reply has no result_tx_id")?
            .to_owned())
    }
}

impl Drop for Wallet {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            // kill() is abrupt, and simplewallet only writes its scan progress to disk on `store` or a clean exit.
            // Not given long: a wallet whose node hangs may hang with it, and this also runs on the way out.
            let stored = rpc::call_within(
                Duration::from_secs(10),
                &self.url,
                "store",
                json!({}),
                Some(&self.jwt_secret),
            );
            if let Err(error) = stored {
                log::warn!("could not save the wallet before stopping it: {error:#}");
            }
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// Runs simplewallet with the password on stdin, which keeps it out of the process list. Output is discarded:
/// wallet creation prints the secret view key, and the RPC server writes to its own log file.
fn spawn(simplewallet: &Path, password: &str, args: &[&str]) -> Result<Child> {
    let mut command = Command::new(simplewallet);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Own process group, so a Ctrl-C in the terminal reaches only us and Drop stops the wallet in order.
    // shortcut: Unix only. On Windows the wallet also gets the console's Ctrl-C; handle it with the Windows build.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command
        .spawn()
        .with_context(|| format!("starting {}", simplewallet.display()))?;
    // Dropping the handle closes stdin; simplewallet reads just this one line.
    writeln!(child.stdin.take().expect("stdin is piped"), "{password}")?;
    Ok(child)
}

/// Atomic units as a decimal number: 1_500_000_000_000 with 12 decimals is 1.500000000000. Errors on a decimal
/// count no real asset has.
pub fn units(amount: u64, decimals: u32) -> Result<Decimal> {
    Ok(Decimal::try_from_i128_with_scale(amount.into(), decimals)?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::daemon;
    use std::path::PathBuf;

    pub const PASSWORD: &str = "Throwaway-Test-9482!";

    /// Where the live tests find simplewallet and a Zano node, and a fresh directory for their wallet file.
    pub fn live() -> (PathBuf, String, PathBuf) {
        let bin = std::env::var("MM_TEST_SIMPLEWALLET")
            .unwrap_or(concat!(env!("CARGO_MANIFEST_DIR"), "/zano-bin/bin/simplewallet").into());
        let daemon_url = std::env::var("MM_TEST_DAEMON").unwrap_or("http://localhost:11211".into());
        let dir = std::env::temp_dir().join(format!("mmnode-test-{}", rpc::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        (bin.into(), daemon_url, dir)
    }

    /// A new wallet on the real simplewallet that never holds funds, with the node it uses and its directory,
    /// which the caller removes.
    pub fn throwaway() -> (Wallet, String, PathBuf) {
        let (bin, daemon_url, dir) = live();
        let wallet = Wallet::start(&bin, &dir.join("test.wallet"), PASSWORD, &daemon_url).unwrap();
        (wallet, daemon_url, dir)
    }

    #[test]
    fn units_puts_the_decimal_point_in_place() {
        assert_eq!(
            units(1_500_000_000_000, 12).unwrap().to_string(),
            "1.500000000000"
        );
        assert_eq!(units(7, 4).unwrap().to_string(), "0.0007");
        assert!(units(7, 40).is_err());
    }

    /// Runs the real simplewallet against a real node with a throwaway wallet.
    #[test]
    #[ignore = "needs simplewallet and a synced Zano node: cargo test -- --ignored"]
    fn serves_a_new_wallet_and_stops_cleanly() {
        let (bin, daemon_url, dir) = live();
        let file = dir.join("test.wallet");
        let password = PASSWORD;

        // What the window's password form relies on: a new wallet, and telling its password from another.
        create(bin.as_ref(), &file, password, &daemon_url).unwrap();
        check_password(bin.as_ref(), &file, password).unwrap();
        let wrong = check_password(bin.as_ref(), &file, "Not-The-Password-1!").unwrap_err();
        assert_eq!(wrong.to_string(), "that password does not open the wallet");

        let mut wallet = Wallet::start(bin.as_ref(), &file, password, &daemon_url).unwrap();
        assert!(wallet.address().unwrap().starts_with("Zx"));
        assert!(matches!(wallet.history(10).unwrap(), (transfers, 0) if transfers.is_empty()));
        let balances = wallet.balances().unwrap();
        assert!(
            balances
                .iter()
                .any(|b| b.asset_info.asset_id == ZANO && b.asset_info.decimal_point == 12)
        );
        assert!(balances.iter().all(|b| b.unlocked == 0));

        // The sync gate's condition becomes true: the wallet catches up with the node.
        let node = daemon::info(&daemon_url).unwrap();
        assert!(node.synced);
        let caught_up = (0..60).any(|_| {
            std::thread::sleep(Duration::from_secs(1));
            wallet.height().unwrap() + 2 >= node.height
        });
        assert!(
            caught_up,
            "wallet at {} of {}",
            wallet.height().unwrap(),
            node.height
        );
        wallet.check_alive().unwrap();

        // The node's asset and alias lookups, as the dry run uses them.
        assert_eq!(
            daemon::asset_decimals(&daemon_url, crate::engine::FUSD).unwrap(),
            4
        );
        assert!(daemon::asset_decimals(&daemon_url, &"0".repeat(64)).is_err());
        assert_eq!(
            daemon::alias_of(&daemon_url, &wallet.address().unwrap()).unwrap(),
            None
        );

        // What the alias form in Settings relies on: who owns a name, what one costs, and a wallet that will
        // not register one it cannot pay for. This wallet is empty, so nothing can be spent here.
        let free = "mmnode-selftest-free-name";
        assert_eq!(daemon::alias_owner(&daemon_url, free).unwrap(), None);
        let taken = rpc::call(
            &daemon_url,
            "get_aliases",
            json!({"offset": 0, "count": 1}),
            None,
        )
        .unwrap();
        let taken = &taken["aliases"][0];
        assert_eq!(
            daemon::alias_owner(&daemon_url, taken["alias"].as_str().unwrap())
                .unwrap()
                .as_deref(),
            taken["address"].as_str()
        );

        // A swap proposal is asked for in the form the wallet takes. With nothing in the wallet it is turned
        // down for want of money, not for how it was asked.
        let refusal = wallet
            .propose_swap(
                taken["address"].as_str().unwrap(),
                (ZANO, 1_000_000_000_000),
                (crate::engine::FUSD, 10_000),
                10_000_000_000,
            )
            .unwrap_err();
        println!("an empty wallet's answer to a swap proposal: {refusal:#}");
        assert!(format!("{refusal:#}").contains("NOT_ENOUGH_MONEY"));
        assert!(wallet.recent(10).unwrap().is_empty());
        assert!(daemon::alias_cost(&daemon_url, free).unwrap() > 10_000_000_000); // more than the network fee alone
        let refusal = wallet
            .register_alias(&wallet.address().unwrap(), free)
            .unwrap_err();
        assert!(
            format!("{refusal:#}").contains("NOT_ENOUGH_MONEY"),
            "{refusal:#}"
        );

        // The swap calls exist and turn down what is not a proposal. (A real one takes a counterparty.)
        for refusal in [
            wallet.swap_info("00ff").unwrap_err(),
            wallet.accept_swap("00ff").unwrap_err(),
        ] {
            let refusal = format!("{refusal:#}");
            assert!(refusal.contains("Failed to parse proposal"), "{refusal}");
            assert!(
                !refusal.to_lowercase().contains("method not found"),
                "{refusal}"
            );
        }

        // Stopping saves: the wallet file is rewritten on the way out.
        let saved_before = std::fs::metadata(&file).unwrap().modified().unwrap();
        let address = wallet.address().unwrap();
        drop(wallet);
        assert!(std::fs::metadata(&file).unwrap().modified().unwrap() > saved_before);

        // The same file opens again as the same wallet, and only with the right password.
        assert!(Wallet::start(bin.as_ref(), &file, "not the password", &daemon_url).is_err());
        assert_eq!(
            Wallet::start(bin.as_ref(), &file, password, &daemon_url)
                .unwrap()
                .address()
                .unwrap(),
            address
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
