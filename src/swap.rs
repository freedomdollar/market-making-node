//! The gate in front of the wallet: checks a taker's ionic swap proposal against the order of ours it claims to
//! fill. What passes here is paid out, and a swap cannot be undone.

use crate::dex::Side;
use crate::wallet::{ZANO, ZANO_DECIMALS, units};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;

/// What a proposal would do, as our own wallet reads it. The wallet works these figures out from the proposed
/// transaction itself, using our keys, so they are what would really happen and not what the proposer claims.
#[derive(Deserialize, Debug, Clone)]
pub struct Proposal {
    /// What we would receive.
    pub to_finalizer: Vec<Funds>,
    /// What we would pay.
    pub to_initiator: Vec<Funds>,
    /// The network fee the proposer put in. If it is less than the full fee, the accepting wallet pays the rest.
    pub fee_paid_by_a: u64,
}

/// An amount of one asset, in its atomic units.
#[derive(Deserialize, Debug, Clone)]
pub struct Funds {
    pub asset_id: String,
    pub amount: u64,
}

/// The order of ours a proposal is measured against. Side and price come from our own order log, not from what
/// the server says about the order now.
pub struct Ours {
    pub side: Side,
    /// ZANO per fUSD.
    pub price: Decimal,
    /// fUSD still open.
    pub left: Decimal,
}

/// What changes hands in a swap that passed the check.
#[derive(Debug, PartialEq)]
pub struct Fill {
    pub fusd: Decimal,
    pub zano: Decimal,
}

/// Decides whether accepting `proposal` is the trade our order offers, or a better one. Returns what would change
/// hands, or the reason to refuse.
///
/// `claimed` is the fUSD amount Zano Trade says the swap is for; the proposal must be for exactly that, so the
/// site's books and the chain agree. `fair` is the fair value right now: an order that the market has run through
/// since it was placed is not honoured. `full_fee` is the node's network fee, which the proposer must cover.
pub fn check(
    proposal: &Proposal,
    ours: &Ours,
    claimed: Decimal,
    fair: Decimal,
    fusd_asset: &str,
    fusd_decimals: u32,
    full_fee: u64,
) -> Result<Fill, String> {
    let ([receive], [pay]) = (&proposal.to_finalizer[..], &proposal.to_initiator[..]) else {
        return Err("it does not move exactly one asset each way".to_owned());
    };
    // Selling fUSD we pay fUSD and receive ZANO; buying it is the reverse. Anything else is not our trade,
    // whatever the amounts: a look-alike token has its own asset ID.
    let (fusd, zano) = match ours.side {
        Side::Sell => (pay, receive),
        Side::Buy => (receive, pay),
    };
    if !fusd.asset_id.eq_ignore_ascii_case(fusd_asset) || !zano.asset_id.eq_ignore_ascii_case(ZANO)
    {
        return Err(format!(
            "it pays us asset {} for asset {}, which is not this order's trade",
            receive.asset_id, pay.asset_id
        ));
    }
    let amount =
        |funds: &Funds, decimals| units(funds.amount, decimals).map_err(|error| error.to_string());
    let (tokens, zano) = (amount(fusd, fusd_decimals)?, amount(zano, ZANO_DECIMALS)?);
    if tokens <= Decimal::ZERO || zano <= Decimal::ZERO {
        return Err("it moves nothing one way".to_owned());
    }
    if tokens != claimed {
        return Err(format!(
            "it is for {tokens} fUSD while Zano Trade says {claimed}"
        ));
    }
    if tokens > ours.left {
        return Err(format!(
            "it is for {tokens} fUSD and the order has {} left",
            ours.left
        ));
    }

    // The ZANO that `tokens` are worth at our price, cut to ZANO's 12 decimals. Cutting is what the site's own
    // client does when it builds a proposal, so an honest one is for exactly this figure. A sale may bring in
    // more, never less; a purchase may cost less, never more.
    let worth = tokens
        .checked_mul(ours.price)
        .ok_or("the amounts are too large to check")?;
    let worth = worth.round_dp_with_strategy(ZANO_DECIMALS, RoundingStrategy::ToZero);
    let (bad_price, through_fair) = match ours.side {
        Side::Sell => (zano < worth, ours.price < fair),
        Side::Buy => (zano > worth, ours.price > fair),
    };
    if bad_price {
        return Err(format!(
            "it trades {tokens} fUSD for {zano} ZANO and our price makes that {worth} ZANO"
        ));
    }
    if through_fair {
        return Err(format!(
            "the market moved: our price {} is now on the wrong side of fair value {}",
            ours.price,
            fair.round_dp(12)
        ));
    }
    if proposal.fee_paid_by_a < full_fee {
        return Err(format!(
            "it covers {} of the network fee of {full_fee} and would leave the rest to us",
            proposal.fee_paid_by_a
        ));
    }
    Ok(Fill { fusd: tokens, zano })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FUSD: &str = "86143388bd056a8f0bab669f78f14873fac8e2dd8d57898cdb725a2d5e2e4f8f";
    const FEE: u64 = 10_000_000_000; // 0.01 ZANO

    fn d(number: &str) -> Decimal {
        number.parse().unwrap()
    }

    fn funds(asset_id: &str, amount: u64) -> Vec<Funds> {
        vec![Funds {
            asset_id: asset_id.to_owned(),
            amount,
        }]
    }

    /// Our ask of 50 fUSD at 0.319043827567 ZANO, and the honest proposal that takes all of it: we pay 50 fUSD
    /// (4 decimals) and receive 50 x 0.319043827567 = 15.95219137835 ZANO (12 decimals).
    fn ask() -> (Ours, Proposal) {
        let ours = Ours {
            side: Side::Sell,
            price: d("0.319043827567"),
            left: d("50"),
        };
        let proposal = Proposal {
            to_finalizer: funds(ZANO, 15_952_191_378_350),
            to_initiator: funds(FUSD, 500_000),
            fee_paid_by_a: FEE,
        };
        (ours, proposal)
    }

    /// Our bid for 50 fUSD at 0.3175 ZANO, and the honest proposal: we receive 50 fUSD and pay 15.875 ZANO.
    fn bid() -> (Ours, Proposal) {
        let ours = Ours {
            side: Side::Buy,
            price: d("0.3175"),
            left: d("50"),
        };
        let proposal = Proposal {
            to_finalizer: funds(FUSD, 500_000),
            to_initiator: funds(ZANO, 15_875_000_000_000),
            fee_paid_by_a: FEE,
        };
        (ours, proposal)
    }

    fn checked(ours: &Ours, proposal: &Proposal) -> Result<Fill, String> {
        check(proposal, ours, d("50"), d("0.3185"), FUSD, 4, FEE)
    }

    #[test]
    fn honest_proposals_pass() {
        let (ours, proposal) = ask();
        assert_eq!(
            checked(&ours, &proposal),
            Ok(Fill {
                fusd: d("50"),
                zano: d("15.95219137835")
            })
        );
        let (ours, proposal) = bid();
        assert_eq!(
            checked(&ours, &proposal),
            Ok(Fill {
                fusd: d("50"),
                zano: d("15.875")
            })
        );

        // A part of the order, with a product that does not fit 12 decimals: 12.3456 x 0.319043827567 is
        // 3.9387874776111552, which the taker's client cuts to 3.938787477611.
        let (ours, mut proposal) = ask();
        proposal.to_initiator = funds(FUSD, 123_456);
        proposal.to_finalizer = funds(ZANO, 3_938_787_477_611);
        let fill = check(&proposal, &ours, d("12.3456"), d("0.3185"), FUSD, 4, FEE);
        assert_eq!(
            fill,
            Ok(Fill {
                fusd: d("12.3456"),
                zano: d("3.938787477611")
            })
        );
        proposal.to_finalizer = funds(ZANO, 3_938_787_477_610); // one unit less is too little
        assert!(check(&proposal, &ours, d("12.3456"), d("0.3185"), FUSD, 4, FEE).is_err());

        // A taker who gives us a better price than we asked is welcome.
        let (ours, mut proposal) = ask();
        proposal.to_finalizer = funds(ZANO, 16_000_000_000_000);
        assert!(checked(&ours, &proposal).is_ok());
        let (ours, mut proposal) = bid();
        proposal.to_initiator = funds(ZANO, 15_000_000_000_000);
        assert!(checked(&ours, &proposal).is_ok());
    }

    #[test]
    fn a_worse_price_is_refused_down_to_the_last_unit() {
        let (ours, mut proposal) = ask();
        proposal.to_finalizer = funds(ZANO, 15_952_191_378_349); // one atomic unit short
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("our price makes that")
        );
        let (ours, mut proposal) = bid();
        proposal.to_initiator = funds(ZANO, 15_875_000_000_001); // one atomic unit too much
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("our price makes that")
        );
    }

    #[test]
    fn the_wrong_assets_are_refused_whatever_the_amounts() {
        // A look-alike token in place of fUSD on a bid: the amounts are right, the asset is worthless.
        let (ours, mut proposal) = bid();
        proposal.to_finalizer = funds(
            "69bb69c47aad821dcfd3d984b2a76b3aa0b31ea5070198221793d4a437e291de",
            500_000,
        );
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("not this order's trade")
        );
        // Another asset in place of ZANO on an ask.
        let (ours, mut proposal) = ask();
        proposal.to_finalizer = funds(FUSD, 15_952_191_378_350);
        assert!(checked(&ours, &proposal).is_err());
        // The legs the wrong way round: a proposal that sells us fUSD against our order to sell it.
        let (ours, _) = ask();
        let (_, reversed) = bid();
        assert!(
            checked(&ours, &reversed)
                .unwrap_err()
                .contains("not this order's trade")
        );
        // More than one asset in a leg, or none.
        let (ours, mut proposal) = ask();
        proposal.to_initiator.push(Funds {
            asset_id: ZANO.to_owned(),
            amount: 1,
        });
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("exactly one asset")
        );
        proposal.to_initiator.clear();
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("exactly one asset")
        );
    }

    #[test]
    fn amounts_must_match_the_order_and_the_site() {
        // 60 fUSD at the right price, but the site says the swap is for 50 and the order has only 50 left.
        let (ours, mut proposal) = ask();
        proposal.to_initiator = funds(FUSD, 600_000);
        proposal.to_finalizer = funds(ZANO, 19_142_629_654_020);
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("Zano Trade says 50")
        );
        assert!(
            check(&proposal, &ours, d("60"), d("0.3185"), FUSD, 4, FEE)
                .unwrap_err()
                .contains("the order has 50 left")
        );
        // Nothing for nothing is not a swap, and neither is something for nothing.
        let (ours, mut proposal) = ask();
        proposal.to_finalizer = funds(ZANO, 0);
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("moves nothing")
        );
        let (ours, mut proposal) = bid();
        proposal.to_finalizer = funds(FUSD, 0);
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("moves nothing")
        );
    }

    #[test]
    fn the_fee_and_a_moved_market_are_reasons_to_refuse() {
        // The accepting wallet pays whatever fee the proposer left out. We do not.
        let (ours, mut proposal) = ask();
        proposal.fee_paid_by_a = FEE - 1;
        assert!(
            checked(&ours, &proposal)
                .unwrap_err()
                .contains("leave the rest to us")
        );

        // Fair value has risen above our ask since it was placed: selling there now gives fUSD away.
        let (ours, proposal) = ask();
        assert!(
            check(&proposal, &ours, d("50"), d("0.32"), FUSD, 4, FEE)
                .unwrap_err()
                .contains("wrong side of fair value")
        );
        // And fallen below our bid.
        let (ours, proposal) = bid();
        assert!(
            check(&proposal, &ours, d("50"), d("0.31"), FUSD, 4, FEE)
                .unwrap_err()
                .contains("wrong side of fair value")
        );
    }

    #[test]
    fn the_wallets_reply_parses() {
        // The shape of ionic_swap_get_proposal_info's `proposal`, as the old bot's code documents it.
        let json = r#"{"fee_paid_by_a": 10000000000,
            "to_finalizer": [{"amount": 1000000000000, "asset_id": "97d91442f8f3c22683585eaa60b53757d49bf046a96269cef45c1bc9ff7300cc"}],
            "to_initiator": [{"amount": 10000000000, "asset_id": "d6329b5b1f7c0805b5c345f4957554002a2f557845f64d7645dae0e051a6498a"}]}"#;
        let proposal: Proposal = serde_json::from_str(json).unwrap();
        assert_eq!(
            (
                proposal.fee_paid_by_a,
                proposal.to_finalizer[0].amount,
                proposal.to_initiator[0].asset_id.as_str()
            ),
            (FEE, 1_000_000_000_000, ZANO)
        );
    }
}
