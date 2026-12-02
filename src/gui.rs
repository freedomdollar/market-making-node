//! The window: mm-ui's screens drawn from what the engine publishes, with the user's actions sent back to it.

use crate::config::Config;
use crate::engine::{self, Command};
use crate::{db, wallet};
use anyhow::{Result, anyhow};
use eframe::egui;
use mm_ui::{AppData, Loading, LoadingScreen, MarketMakerUi, Settings, UiAction};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The engine's newest view and when it was made. None until the first one.
type Shared = Arc<Mutex<Option<(AppData, Instant)>>>;

/// How the engine's start stands, for the loading screen.
type SharedLoading = Arc<Mutex<Loading>>;

/// The engine's thread, once it runs. Shared so that `run` can wait for it after the window is gone.
type EngineThread = Arc<Mutex<Option<JoinHandle<Result<()>>>>>;

/// What the engine is started with, kept until the wallet password is known.
struct Start {
    config: Config,
    config_file: PathBuf,
    wallet_file: PathBuf,
    db: rusqlite::Connection,
    quoting: bool,
    inbox: Receiver<Command>,
}

/// The form that asks for the wallet's password or, while there is no wallet yet, for the password of a new one.
struct Unlock {
    start: Start,
    password: String,
    repeat: String,
    error: Option<String>,
}

impl Unlock {
    /// Draws the form. Returns the password once it has opened the wallet, or created one.
    fn show(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let Start {
            config,
            config_file,
            wallet_file,
            ..
        } = &self.start;
        let new = !wallet_file.exists();
        let simplewallet = config.simplewallet();
        let mut submitted = false;
        let form = egui::Rect::from_center_size(ui.max_rect().center(), egui::vec2(480.0, 380.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(form), |ui| {
            let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
                let field = egui::TextEdit::singleline(text).password(true).hint_text(hint);
                ui.add(field.align(egui::Align2::LEFT_CENTER).desired_width(f32::INFINITY))
            };
            let file = wallet_file.display();
            if new {
                ui.heading("Create the node's wallet");
                ui.add_space(8.0);
                ui.label(format!(
                    "The node keeps its own Zano wallet in {file}. Choose a password for it. Back up that file \
                     and keep the password: without both, whatever the wallet holds is lost.\n\nTo use a wallet \
                     you already have, close this window, put the wallet's file there and start again."
                ));
            } else {
                ui.heading("Unlock the wallet");
                ui.add_space(8.0);
                ui.label(format!("Password of the wallet in {file}."));
            }
            ui.add_space(12.0);
            let first = field(ui, &mut self.password, "Password");
            if ui.memory(|memory| memory.focused().is_none()) {
                first.request_focus();
            }
            // Enter sends the form from its last field.
            let mut last = first;
            if new {
                ui.add_space(6.0);
                last = field(ui, &mut self.repeat, "The same password again");
            }
            let entered = last.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.add_space(12.0);
            let button = if new { "Create wallet" } else { "Unlock" };
            submitted = ui.button(button).clicked() || entered;
            if let Some(error) = &self.error {
                ui.add_space(10.0);
                ui.colored_label(ui.visuals().error_fg_color, error);
                // Anything but a refused password is most likely the wallet program itself.
                if !error.contains("password") {
                    ui.label(format!(
                        "The wallet is run with Zano's simplewallet, looked for as {}. Set simplewallet_path in \
                         {} if that is not where it is.",
                        simplewallet.display(),
                        config_file.display()
                    ));
                }
            }
        });
        submitted.then(|| self.submit()).flatten()
    }

    /// Acts on the form as filled in: opens the wallet, or creates it. Returns the password if that worked and
    /// keeps the reason to show if it did not.
    fn submit(&mut self) -> Option<String> {
        let Start {
            config,
            wallet_file,
            ..
        } = &self.start;
        let simplewallet = config.simplewallet();
        // shortcut: simplewallet takes a second or so and the window stands still for it. Give it a thread and a
        // "checking…" line if that second starts to bother.
        let done = if wallet_file.exists() {
            wallet::check_password(&simplewallet, wallet_file, &self.password)
        } else if self.password != self.repeat {
            Err(anyhow!("the two passwords differ"))
        } else {
            let node = &config.settings.node_url;
            wallet::create(&simplewallet, wallet_file, &self.password, node)
        };
        match done {
            Ok(()) => Some(std::mem::take(&mut self.password)),
            Err(error) => {
                let text = format!("{error:#}.");
                let mut rest = text.chars();
                self.error = rest
                    .next()
                    .map(|first| first.to_uppercase().chain(rest).collect());
                None
            }
        }
    }
}

struct App {
    /// The password form, until the engine has been started with what it gave.
    unlock: Option<Unlock>,
    engine: EngineThread,
    ui: MarketMakerUi,
    shared: Shared,
    /// The loading screen, shown from the start of the engine until `loaded`.
    loading: SharedLoading,
    loading_screen: LoadingScreen,
    /// True once the start is over, or the user has gone on to the app without waiting for that.
    loaded: bool,
    commands: Sender<Command>,
    engine_stopped: Arc<AtomicBool>,
    /// Set while a save is on its way to the engine: when it was sent and the settings in force before it.
    save_pending: Option<(Instant, Settings)>,
    /// Where the database is read from and exports are written to.
    data_dir: PathBuf,
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if let Some(unlock) = &mut self.unlock {
            // No engine reads the inbox yet, so a Ctrl-C in the terminal is looked for here.
            ui.ctx().request_repaint_after(Duration::from_millis(250));
            if let Ok(Command::Stop) = unlock.start.inbox.try_recv() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            } else if let Some(password) = unlock.show(ui) {
                let start = self.unlock.take().expect("shown just now").start;
                let (shared, stopped) = (self.shared.clone(), self.engine_stopped.clone());
                let loading = self.loading.clone();
                *self.engine.lock().expect("never held across a panic") =
                    Some(start_engine(start, password, shared, loading, stopped));
            }
            return;
        }
        if self.engine_stopped.load(Ordering::Relaxed) {
            // Without the engine the window would show a market that no longer moves.
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        // Nothing wakes the window when the engine publishes, so it looks a few times a second. That also keeps
        // the "… ago" figures counting.
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        let newest = self
            .shared
            .lock()
            .expect("the lock is never held across a panic")
            .clone();
        if !self.loaded {
            let loading = self
                .loading
                .lock()
                .expect("the lock is never held across a panic")
                .clone();
            // The screens need a view to draw, so the start is not over before the first one is there.
            self.loaded = loading.finished && newest.is_some();
            if !self.loaded {
                ui.ctx().request_repaint(); // the loading screen moves
                self.loaded = self.loading_screen.show(ui, &loading, newest.is_some());
                return;
            }
        }
        let Some((mut data, made)) = newest else {
            return; // not reached: the loading screen is left only once there is a view
        };
        // Durations were right when the view was made; keep them running until the next one arrives.
        let since = made.elapsed().as_secs();
        data.uptime_secs += since;
        data.reference_age_secs += since;
        for order in &mut data.market.orders {
            order.age_secs += since;
        }

        // The engine may correct what was typed (a negative size, say). Once the save has landed, or plainly
        // changed nothing, the form is reloaded so it shows what is really in force.
        if let Some((sent, before)) = &self.save_pending
            && (data.settings != *before || sent.elapsed() > Duration::from_secs(5))
        {
            self.ui.reset_settings_draft();
            self.save_pending = None;
        }

        for action in self.ui.show(ui, &data) {
            if let UiAction::SaveSettings(_) = action {
                self.save_pending = Some((Instant::now(), data.settings.clone()));
            }
            if action == UiAction::ExportFillsCsv {
                match export_fills(&self.data_dir) {
                    // Opening the file is how the user learns where it went.
                    Ok(Some(file)) => ui
                        .ctx()
                        .open_url(egui::OpenUrl::new_tab(format!("file://{}", file.display()))),
                    Ok(None) => log::info!("no fills yet, nothing exported"),
                    Err(error) => log::error!("the fills could not be exported: {error:#}"),
                }
                continue;
            }
            // A send only fails once the engine is gone, which the check at the top handles.
            let _ = self.commands.send(Command::Ui(Box::new(action)));
        }
    }
}

/// Writes every fill on record, with full transaction IDs, to a CSV file in the data directory. Returns the
/// file, or None when there are no fills. Reads the database on its own, read-only: the engine owns the other
/// connection, on its own thread.
fn export_fills(data_dir: &Path) -> Result<Option<PathBuf>> {
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let fills = db::fills(&rusqlite::Connection::open_with_flags(
        data_dir.join(db::FILE),
        flags,
    )?)?;
    if fills.is_empty() {
        return Ok(None);
    }
    // Named for the moment of the export, so an earlier export is not written over.
    let file = data_dir.join(format!("fills-{}.csv", jiff::Timestamp::now().as_second()));
    std::fs::write(&file, fills_csv(&fills))?;
    log::info!("{} fill(s) exported to {}", fills.len(), file.display());
    Ok(Some(file))
}

/// One line per fill, newest first. None of the values can contain a comma or a quote.
fn fills_csv(fills: &[db::Fill]) -> String {
    let mut csv = "time_utc,side,level,price_zano,fusd,zano,fair_value_zano,zano_usd,swap_transaction,zano_trade_id\n".to_owned();
    for fill in fills {
        let time = jiff::Timestamp::from_second(fill.time)
            .map_or_else(|_| fill.time.to_string(), |time| time.to_string());
        let side = if fill.side == crate::dex::Side::Buy {
            "buy"
        } else {
            "sell"
        };
        let db::Fill {
            level,
            price,
            fusd,
            zano,
            fair,
            zano_usd,
            swap_tx,
            transaction_id,
            ..
        } = fill;
        csv += &format!(
            "{time},{side},{level},{price},{fusd},{zano},{fair},{zano_usd},{swap_tx},{transaction_id}\n"
        );
    }
    csv
}

/// Sets the flag when dropped, so the window also learns of an engine that panicked.
struct StoppedOnDrop(Arc<AtomicBool>);

impl Drop for StoppedOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Runs the engine on a thread of its own, publishing its views into `shared` and the steps of its start into
/// `loading`.
fn start_engine(
    start: Start,
    password: String,
    shared: Shared,
    loading: SharedLoading,
    stopped: Arc<AtomicBool>,
) -> JoinHandle<Result<()>> {
    let stopped = StoppedOnDrop(stopped);
    std::thread::spawn(move || {
        let _stopped = stopped;
        let publish = |data| {
            *shared
                .lock()
                .expect("the lock is never held across a panic") = Some((data, Instant::now()))
        };
        let on_loading = |state| {
            *loading
                .lock()
                .expect("the lock is never held across a panic") = state
        };
        let Start {
            config,
            config_file,
            wallet_file,
            db,
            quoting,
            inbox,
        } = start;
        engine::run(
            config,
            &config_file,
            &wallet_file,
            &password,
            db,
            quoting,
            &inbox,
            &publish,
            &on_loading,
        )
    })
}

/// Runs the window on this thread, which must be the main thread, and the engine on its own. Without a
/// `password` the window asks for it first, and the engine starts once it has one that opens the wallet.
/// Returns when the window is closed or the engine stops.
#[allow(clippy::too_many_arguments)] // handed straight on to the engine, see there
pub fn run(
    config: Config,
    config_file: PathBuf,
    wallet_file: PathBuf,
    password: Option<String>,
    db: rusqlite::Connection,
    quoting: bool,
    commands: Sender<Command>,
    inbox: Receiver<Command>,
) -> Result<()> {
    let shared = Shared::default();
    let loading = SharedLoading::default();
    let stopped = Arc::new(AtomicBool::new(false));
    let data_dir = config_file.parent().unwrap_or(Path::new("")).to_owned();
    let engine = EngineThread::default();
    let start = Start {
        config,
        config_file,
        wallet_file,
        db,
        quoting,
        inbox,
    };
    let unlock = match password {
        Some(password) => {
            let thread = start_engine(
                start,
                password,
                shared.clone(),
                loading.clone(),
                stopped.clone(),
            );
            *engine.lock().expect("never held across a panic") = Some(thread);
            None
        }
        None => Some(Unlock {
            start,
            password: String::new(),
            repeat: String::new(),
            error: None,
        }),
    };

    let options = eframe::NativeOptions {
        // The sizes mm-ui was laid out for and the smallest it stays usable at.
        viewport: egui::ViewportBuilder::default()
            .with_title("Market Maker")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1180.0, 720.0]),
        ..Default::default()
    };
    let app = App {
        unlock,
        engine: engine.clone(),
        ui: MarketMakerUi::new(),
        shared,
        loading,
        loading_screen: LoadingScreen::default(),
        loaded: false,
        commands: commands.clone(),
        engine_stopped: stopped,
        save_pending: None,
        data_dir,
    };
    let window = eframe::run_native(
        "Market Maker",
        options,
        Box::new(|creation| {
            mm_ui::install(&creation.egui_ctx);
            Ok(Box::new(app))
        }),
    );

    // The window is gone. Stop the engine, which saves and stops the wallet, and wait for that to finish. There
    // is no engine if the window was closed at the password form.
    let _ = commands.send(Command::Stop);
    let engine = engine.lock().expect("never held across a panic").take();
    let engine_result = match engine {
        Some(engine) => engine
            .join()
            .map_err(|_| anyhow!("the engine stopped with a panic"))?,
        None => Ok(()),
    };
    window.map_err(|error| anyhow!("the window could not run: {error}"))?;
    engine_result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the real simplewallet, offline.
    #[test]
    #[ignore = "needs simplewallet: cargo test -- --ignored"]
    fn the_password_form_creates_a_wallet_and_later_unlocks_it() {
        let (simplewallet, node_url, dir) = wallet::tests::live();
        let mut config = crate::config::tests::sample();
        (config.simplewallet_path, config.settings.node_url) = (simplewallet, node_url);
        let wallet_file = dir.join("main.wallet");
        let start = Start {
            config,
            config_file: dir.join("config.toml"),
            wallet_file: wallet_file.clone(),
            db: db::tests::memory(),
            quoting: false,
            inbox: std::sync::mpsc::channel().1,
        };
        let mut form = Unlock {
            start,
            password: wallet::tests::PASSWORD.to_owned(),
            repeat: "something else".to_owned(),
            error: None,
        };

        // No wallet yet: the password has to be typed the same twice, and simplewallet has to take it.
        assert_eq!(form.submit(), None);
        assert_eq!(form.error.as_deref(), Some("The two passwords differ."));
        (form.password, form.repeat) = ("weak".to_owned(), "weak".to_owned());
        assert_eq!(form.submit(), None);
        assert!(
            form.error
                .as_ref()
                .unwrap()
                .contains("refuses weak passwords")
        );
        assert!(!wallet_file.exists());
        form.password = wallet::tests::PASSWORD.to_owned();
        form.repeat = form.password.clone();
        assert_eq!(form.submit().as_deref(), Some(wallet::tests::PASSWORD));
        assert!(wallet_file.exists());

        // With the wallet there, only its own password is taken.
        form.password = "Not-The-Password-1!".to_owned();
        assert_eq!(form.submit(), None);
        assert_eq!(
            form.error.as_deref(),
            Some("That password does not open the wallet.")
        );
        form.password = wallet::tests::PASSWORD.to_owned();
        assert_eq!(form.submit().as_deref(), Some(wallet::tests::PASSWORD));

        // Without the wallet program the form says so, and names no password.
        form.start.config.simplewallet_path = dir.join("no-such-program");
        assert_eq!(form.submit(), None);
        assert!(!form.error.as_ref().unwrap().contains("password"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn fills_export_as_csv_from_the_fill_log() {
        let dir = std::env::temp_dir().join(format!("mmnode-export-{}", crate::rpc::random_hex()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = |number: &str| number.parse::<rust_decimal::Decimal>().unwrap();
        {
            let db = db::open(&dir.join(db::FILE)).unwrap();
            assert_eq!(export_fills(&dir).unwrap(), None); // nothing to export, no file
            let order = db::LoggedOrder {
                side: crate::dex::Side::Sell,
                level: 1,
                price: d("0.18054"),
            };
            let fill = crate::swap::Fill {
                fusd: d("100"),
                zano: d("18.054"),
            };
            // 1_796_155_797 is 2026-12-01 20:09:57 UTC.
            db::fill_started(
                &db,
                9001,
                1001,
                &order,
                &fill,
                d("0.18"),
                d("5.5"),
                false,
                1_796_155_797,
            )
            .unwrap();
            db::fill_answered(&db, 9001, Ok("aa00ff")).unwrap();
        }
        let file = export_fills(&dir).unwrap().unwrap();
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(file.starts_with(&dir) && name.starts_with("fills-") && name.ends_with(".csv"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "time_utc,side,level,price_zano,fusd,zano,fair_value_zano,zano_usd,swap_transaction,zano_trade_id\n\
             2026-12-01T20:09:57Z,sell,1,0.18054,100,18.054,0.18,5.5,aa00ff,9001\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
