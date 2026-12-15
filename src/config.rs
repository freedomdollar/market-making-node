use anyhow::{Context, Result};
use mm_ui::Settings;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

// Written on first run. It is the only place defaults live. Saving from the Settings screen rewrites the file
// without these comments.
const DEFAULT: &str = r#"# Zano's simplewallet binary, which ships with every Zano release. A bare name is looked up next to this app,
# then on PATH.
simplewallet_path = "simplewallet"

# NonKYC API key and secret, needed for hedging only. Use a key that can trade and cannot withdraw. They are
# kept here in plain text, which is why the app makes this file readable by your user alone.
nonkyc_api_key = ""
nonkyc_api_secret = ""

# Everything below is what the Settings screen edits.
[settings]
# Zano node JSON-RPC address. Use "https://node.zano.org:443" if you do not run your own node. While the node
# named here does not answer, that public node is used in its place.
node_url = "http://localhost:11211"
trade_endpoint = "https://trade.zano.org"
# What fair value is taken from: "exchange_mid" is NonKYC's ZANO/USDT mid price, "dex_mid" is Zano Trade's own.
reference = "exchange_mid"
fusd_value_usd = 1.0
quote_bids = true
quote_asks = true
requote_move_pct = 0.15
min_requote_secs = 30.0
skew_enabled = true
max_skew_pct = 0.2
# One bid and one ask per level: distance from fair value in percent, size in fUSD.
levels = [
    { offset_pct = 1.0, size = 500.0 },
    { offset_pct = 1.5, size = 1000.0 },
    { offset_pct = 2.0, size = 2000.0 },
]

[settings.hedge]
enabled = false
exchange = "non_kyc"
market = "zano_usdt"
order_type = "limit_then_market"
threshold_zano = 25.0
limit_wait_secs = 20.0
max_slippage_pct = 0.25
fee_pct = 0.2
# Quote, and take, no more than the exchange could hedge right now: what its book holds within the largest
# slippage and the account can pay for. Set to false to quote the full sizes whatever the exchange can take.
size_to_depth = true

# Market taking: proposing a swap to the owner of an order priced better than fair value. Most owners approve
# by hand, so many takes never settle. Withdrawing a take cancels its proposal on Zano Trade; an owner who had
# already fetched it can still complete it.
[settings.taking]
enabled = false
min_edge_pct = 1.0
max_fusd = 25.0

[settings.risk]
max_zano_in_bids = 1000.0
max_fusd_in_asks = 5000.0
pause_unhedged_zano = 150.0
stale_reference_secs = 15.0
peg_deviation_pct = 2.0
min_usdt_warning = 500.0
cancel_on_quit = true
notify_hedge_failure = true
# Pause once this many swaps came in within an hour, or this many hedges were given up within an hour; and for
# the rest of the UTC day once its trading is down this many USD at today's prices. 0 for no limit.
max_fills_per_hour = 30.0
max_hedge_failures_per_hour = 3.0
max_daily_loss_usd = 100.0
"#;

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    /// As written in the file. Use `simplewallet()` to run it.
    pub simplewallet_path: PathBuf,
    // Absent from config files written before hedging existed.
    #[serde(default)]
    pub nonkyc_api_key: String,
    #[serde(default)]
    pub nonkyc_api_secret: String,
    pub settings: Settings,
}

pub fn load(path: &Path) -> Result<Config> {
    if !path.exists() {
        fs::write(path, DEFAULT).with_context(|| format!("writing {}", path.display()))?;
        log::info!("wrote a default config to {}", path.display());
    }
    owner_only(path)?;
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("invalid config {}", path.display()))
}

/// The config holds exchange API keys, so no other user of the machine may read it. Nothing to do on Windows,
/// where a file in the user's profile is private already.
fn owner_only(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .with_context(|| format!("making {} private", path.display()))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn parse(text: &str) -> Result<Config> {
    let mut config: Config = toml::from_str(text)?;
    sanitize(&mut config.settings);
    Ok(config)
}

/// Writes the config next to `path` first and renames it into place, so a crash cannot leave half a file.
pub fn save(path: &Path, config: &Config) -> Result<()> {
    let temporary = path.with_extension("toml.new");
    // Created empty and made private before the keys go in.
    fs::write(&temporary, "").with_context(|| format!("writing {}", temporary.display()))?;
    owner_only(&temporary)?;
    fs::write(&temporary, toml::to_string(config)?)
        .with_context(|| format!("writing {}", temporary.display()))?;
    fs::rename(&temporary, path).with_context(|| format!("replacing {}", path.display()))
}

/// Makes hand-edited or typed-in settings safe to act on. Every number here is a size, a distance or a duration,
/// so none may be negative: a negative offset, for one, would bid above fair value and ask below it.
pub fn sanitize(settings: &mut Settings) {
    let Settings {
        fusd_value_usd,
        levels,
        requote_move_pct,
        min_requote_secs,
        max_skew_pct,
        hedge,
        taking,
        risk,
        ..
    } = settings;
    let mut numbers = vec![
        fusd_value_usd,
        requote_move_pct,
        min_requote_secs,
        max_skew_pct,
        &mut hedge.threshold_zano,
        &mut hedge.limit_wait_secs,
        &mut hedge.max_slippage_pct,
        &mut hedge.fee_pct,
        &mut taking.min_edge_pct,
        &mut taking.max_fusd,
        &mut risk.max_zano_in_bids,
        &mut risk.max_fusd_in_asks,
        &mut risk.pause_unhedged_zano,
        &mut risk.stale_reference_secs,
        &mut risk.peg_deviation_pct,
        &mut risk.min_usdt_warning,
        &mut risk.max_fills_per_hour,
        &mut risk.max_hedge_failures_per_hour,
        &mut risk.max_daily_loss_usd,
    ];
    for level in levels.iter_mut() {
        level.offset_pct = level.offset_pct.min(50.0); // further out than that is a typo, not a quote
        numbers.extend([&mut level.offset_pct, &mut level.size]);
    }
    for number in numbers {
        if !number.is_finite() || *number < 0.0 {
            *number = 0.0;
        }
    }
    if settings.fusd_value_usd == 0.0 {
        settings.fusd_value_usd = 1.0; // what fUSD is counted at where its market price is not known
    }
}

impl Config {
    /// The simplewallet binary to run. A bare name means the file of that name next to this app, which is where
    /// a release puts it, and failing that whatever PATH finds.
    pub fn simplewallet(&self) -> PathBuf {
        let beside = std::env::current_exe().ok().and_then(|app| {
            let name = self.simplewallet_path.file_name()?;
            let file = app
                .parent()?
                .join(name)
                .with_extension(std::env::consts::EXE_EXTENSION);
            (self.simplewallet_path.components().count() == 1 && file.is_file()).then_some(file)
        });
        beside.unwrap_or_else(|| self.simplewallet_path.clone())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The shipped defaults with fixed quote levels: 0.3 %, 0.6 % and 1 % for 500, 1000 and 2000 fUSD. Tests
    /// across the crate have their figures worked out by hand for these, and must not move when the shipped
    /// levels do.
    pub fn sample() -> Config {
        let mut config = parse(DEFAULT).unwrap();
        let level = |offset_pct, size| mm_ui::QuoteLevel { offset_pct, size };
        config.settings.levels = vec![level(0.3, 500.0), level(0.6, 1000.0), level(1.0, 2000.0)];
        config
    }

    #[test]
    fn default_config_parses_and_survives_a_save() {
        let mut config = parse(DEFAULT).unwrap();
        assert_eq!(config.settings.node_url, "http://localhost:11211");
        let offsets: Vec<f64> = config
            .settings
            .levels
            .iter()
            .map(|level| level.offset_pct)
            .collect();
        assert_eq!(offsets, [1.0, 1.5, 2.0]);
        assert!(!config.settings.hedge.enabled); // hedging is opt-in
        assert!(!config.settings.taking.enabled); // and so is taking
        // A config written before taking existed has no section for it, and reads as switched off.
        let section = "[settings.taking]\nenabled = false\nmin_edge_pct = 1.0\nmax_fusd = 25.0\n";
        let older = DEFAULT.replace(section, "");
        assert!(older.len() < DEFAULT.len() && !parse(&older).unwrap().settings.taking.enabled);
        // One written before the activity limits existed gets them at their defaults, not switched off.
        let limits = DEFAULT.find("# Pause once this many swaps").unwrap();
        let risk = parse(&DEFAULT[..limits]).unwrap().settings.risk;
        assert_eq!(
            (
                risk.max_fills_per_hour,
                risk.max_hedge_failures_per_hour,
                risk.max_daily_loss_usd
            ),
            (30.0, 3.0, 100.0)
        );
        assert!(config.nonkyc_api_key.is_empty() && config.nonkyc_api_secret.is_empty());
        config.nonkyc_api_key = "key".to_owned();
        config.nonkyc_api_secret = "secret".to_owned();

        let file =
            std::env::temp_dir().join(format!("mmnode-config-{}.toml", crate::rpc::random_hex()));
        save(&file, &config).unwrap();
        // It holds keys now, so only the owner may read it.
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::MetadataExt::mode(&std::fs::metadata(&file).unwrap()) & 0o777,
            0o600
        );
        let reloaded = load(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(
            reloaded.settings == config.settings
                && reloaded.simplewallet_path == config.simplewallet_path
        );
        assert_eq!(
            (
                reloaded.nonkyc_api_key.as_str(),
                reloaded.nonkyc_api_secret.as_str()
            ),
            ("key", "secret")
        );

        // A config written before hedging existed has no keys and still loads.
        let old = DEFAULT
            .replace("nonkyc_api_key = \"\"\n", "")
            .replace("nonkyc_api_secret = \"\"\n", "");
        assert!(
            !old.contains("nonkyc_api_key =") && parse(&old).unwrap().nonkyc_api_key.is_empty()
        );
    }

    #[test]
    fn unsafe_numbers_are_neutralised() {
        let mut settings = sample().settings;
        settings.levels[0].offset_pct = -0.3; // would quote at a loss
        settings.levels[1].size = f64::NAN;
        settings.levels[2].offset_pct = 5000.0;
        settings.risk.max_zano_in_bids = -1.0;
        settings.fusd_value_usd = 0.0;
        sanitize(&mut settings);
        assert_eq!(settings.levels[0].offset_pct, 0.0);
        assert_eq!(settings.levels[1].size, 0.0);
        assert_eq!(settings.levels[2].offset_pct, 50.0);
        assert_eq!(settings.risk.max_zano_in_bids, 0.0);
        assert_eq!(settings.fusd_value_usd, 1.0);

        // A hand-edited file goes through the same check.
        let edited = DEFAULT.replace(
            "{ offset_pct = 1.0, size = 500.0 }",
            "{ offset_pct = -0.3, size = 500.0 }",
        );
        assert_eq!(parse(&edited).unwrap().settings.levels[0].offset_pct, 0.0);
    }
}
