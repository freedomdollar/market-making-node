# Market Maker node for fUSD

A desktop app that makes a market in fUSD against ZANO on [Zano Trade](https://trade.zano.org). It keeps buy and
sell orders around a fair price taken from the NonKYC exchange, answers the swaps that fill them from its own
wallet, and can hedge what it takes on by trading ZANO/USDT on NonKYC.

## What it needs

- A Zano node that is in sync: your own on `http://localhost:11211`, or `https://node.zano.org:443`. While
  your own node does not answer, the app uses that public node and goes back to yours once it is in sync again.
- Zano's `simplewallet`, which ships with every Zano release. A release of this app has it in the same folder.
  Otherwise put it there, have it on your `PATH`, or set `simplewallet_path` in the config file.
- ZANO and fUSD in the app's wallet, and a Zano alias for it (Zano Trade requires one; Settings can register it).
- For hedging only: a NonKYC account holding both ZANO and USDT, and an API key that can trade and cannot withdraw.

## Running it

    ./mmnode

The first start asks for a password and creates the app's wallet. Send it ZANO and fUSD, register an alias under
Settings, check the quote levels there, then switch quoting on. Nothing is placed until you do.

    ./mmnode --headless            no window; set MM_WALLET_PASSWORD to the wallet's password
    ./mmnode --headless --quote    start with quoting on: this places real orders
    ./mmnode --data-dir <folder>   keep everything in another folder

Closing the window, or Ctrl-C, takes the orders off the book (unless you turned that off) and saves the wallet.

On Windows, `simplewallet.exe` needs Microsoft's Visual C++ runtime ("Visual C++ Redistributable", x64). Most
machines have it; install it if the wallet does not start. A console window with the app's log opens beside
the app. On macOS a downloaded release is not signed: clear the download flag once, before the first start,
with `xattr -dr com.apple.quarantine <the unpacked folder>`.

The Wallet screen has the address to deposit to, as text and as a QR code, with the wallet's balances and
transactions. The Report screen says whether the trading makes money: what the swaps and hedge trades changed in
your holdings, valued at today's prices, by day and in total. Deposits and withdrawals are not counted as trading.

## Where things are kept

Everything is in one folder: `~/.local/share/mmnode` on Linux, `~/Library/Application Support/mmnode` on macOS,
`%APPDATA%\mmnode` on Windows.

| File | What it is |
| --- | --- |
| `config.toml` | All settings, and the NonKYC API key and secret in plain text. Only your user can read it. |
| `main.wallet` | The wallet. Back it up, with its password: without both, what it holds is lost. |
| `mmnode.db` | Every order placed, swap answered and hedge order sent. |
| `main.log` | simplewallet's own log. |
| `fills-*.csv` | Exports from the Trades screen. |

## Hedging

Off until you switch it on under Settings and the API key and secret are set. A swap that brings ZANO in is hedged
by selling ZANO for USDT on NonKYC, one that sends ZANO out by buying it back, once more than the threshold is
owed. The exchange account therefore needs ZANO to sell and USDT to buy with; the app does not move funds between
the wallet and the exchange. Only NonKYC's ZANO/USDT market is supported.

Unless you switch it off, quotes and takes are sized to what the exchange could hedge at that moment: what
its book holds within the largest slippage, and no more than the account can pay for. On a thin book that can
be very little, or nothing on one side; the Market screen shows the figure, and a line under the header says
when a side is left without quotes. Orders on the book that have become more than could be hedged are
replaced at once, without waiting for the shortest time between requotes.

A hedge is made right after its swap or not at all. If the order cannot be placed (no funds on the exchange, or
the exchange turns it down), does not fill within the largest slippage, or could not go out within 30 seconds of
the fill, the hedge is cancelled: the fill, or the rest of it, stays unhedged and the Trades screen says why. It
is never made later, when the price may have moved.

## Market taking

Off until you switch it on under Settings. When someone else's order on the pair is priced better than fair
value by at least the percentage you set, after the network fee, the app places an order of its own at that
price and proposes the swap to the other order's owner. It takes one order at a time and no more than the size
you set. The take is withdrawn when their order goes, when the price stops being good enough, or when quoting
is paused, put on hold or the app closes.

Two things to know. Most owners on Zano Trade approve swaps by hand, so many takes never settle. And the
proposal travels through Zano Trade's servers: withdrawing cancels it there, so an owner who had not fetched
it yet never gets it. One whose browser or bot had already fetched it still holds it, and can complete the
swap for as long as the wallet has not spent the outputs it was built from. The app therefore keeps looking
in the wallet for the swaps of takes it withdrew, and records one that settles after all as a fill.

## Building

    cargo build --release
    cargo test --workspace         unit tests, no network
    cargo test -- --ignored        live tests: need simplewallet in zano-bin/bin, a synced node on localhost:11211,
                                   and for the exchange account MM_TEST_NONKYC_KEY and MM_TEST_NONKYC_SECRET
    ./package.sh                   a release archive in dist/ for the system it runs on: the app with Zano's
                                   simplewallet, which it downloads and checks. On Windows, run it in Git Bash

Every push to GitHub builds and tests on Linux, Windows and macOS (Apple Silicon), and leaves the three release
archives on the run's page under Actions.
