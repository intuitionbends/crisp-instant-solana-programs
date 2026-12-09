//! The rules of an Instant Markets trade, with no Solana in them: the money arithmetic, the refusals, the bytes the
//! oracle signs for a reading, and the Up/Down rule (module 1). The vault program, the Up/Down module program, the
//! tests and the TypeScript client's fixtures all use these, so the code that moves money is the code under test.
//!
//! Restated from `crisp-instant-evm`: `src/InstantVault.sol` (`payout`, `returned`, `liability`, `feeOf`,
//! `_amounts`, the fee and daily-loss checks in `_open`, the money moves in `_settle`) and `src/modules/
//! UpDownModule.sol`. Words follow the Instant Markets glossary (`crisp-instant/docs/glossary.md`).
//!
//! Units are cents ("units") everywhere here. The program converts to token base units at its edges.

#![no_std]

pub mod updown;

pub use instant_module_interface::{Outcome, Reading, MAX_LINE};

/// Basis points in one whole.
pub const BPS: u64 = 10_000;

/// The lowest price a trade may fill at: 1.01, so a win always pays more than the stake.
pub const MIN_PRICE_X100: u16 = 101;

/// Which way a trade says the line goes (module 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Side {
    Up = 0,
    Down = 1,
}

impl Side {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Side::Up),
            1 => Some(Side::Down),
            _ => None,
        }
    }
}

/// Why an order was not filled, or why a trade was not settled or voided. The numbers are the BSC vault's (InstantVault
/// v1): 0 to 22 and 24 mean the same on both chains, so the engine and the console read results from both alike; 23 is
/// Solana's own (BSC keeps the number unused). Append only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Refusal {
    Expired = 0,
    BadStake = 1,
    Duplicate = 2,
    NoPermission = 3,
    OverPerTradeMax = 4,
    PriceBelowMin = 5,
    PriceOutOfRange = 6,
    FeeTooHigh = 7,
    BalanceShort = 8,
    DailyLossLimit = 9,
    HouseShort = 10,
    UnknownModule = 11,
    ModuleClosed = 12,
    /// Kept for the numbering. On Solana a module must be an immutable program, so its code cannot change.
    ModuleCodeChanged = 13,
    BadReadingIndex = 14,
    WrongMarket = 15,
    ModuleRefused = 16,
    ModuleFailed = 17,
    UnknownTrade = 18,
    StaleTrade = 19,
    AlreadyFinal = 20,
    NotDecided = 21,
    BadVoidReason = 22,
    /// Solana only: every one of the player's trade slots holds an open trade, a handed-back one whose lock is not
    /// released yet, or a closed one whose order could still be sent again (its deadline has not passed).
    NoTradeSlot = 23,
    /// The order's event has no open pool (never opened, or closed). Both chains; checked after `DailyLossLimit` and
    /// before `HouseShort`.
    PoolClosed = 24,
}

/// What a winning stake pays at a price, rounded down to a whole unit. Never more than stake × price.
pub fn payout(stake_units: u64, price_x100: u16) -> u64 {
    (stake_units as u128 * price_x100 as u128 / 100) as u64
}

/// What comes back on a stake: the payout on a win, the stake on a tie or a void, nothing on a loss.
pub fn returned(outcome: Outcome, stake_units: u64, price_x100: u16) -> u64 {
    match outcome {
        Outcome::Won => payout(stake_units, price_x100),
        Outcome::Tied | Outcome::Void => stake_units,
        Outcome::Lost | Outcome::NotYet => 0,
    }
}

/// The most the house can lose on a stake at a price, with no fee.
pub fn liability(stake_units: u64, price_x100: u16) -> u64 {
    payout(stake_units, price_x100) - stake_units
}

/// The fee on a stake, rounded down, or up when the vault is set to round fees up.
pub fn fee_of(stake_units: u64, bps: u16, rounds_up: bool) -> u64 {
    let n = stake_units as u128 * bps as u128;
    let fee = if rounds_up { n.div_ceil(BPS as u128) } else { n / BPS as u128 };
    fee as u64
}

/// A trade's fee, its winning payout on the stake less the fee, and the house liability it locks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Amounts {
    pub fee: u64,
    pub pay: u64,
    pub liability: u64,
}

/// `_amounts` on BSC: the fee comes off the stake first, the price applies to what is left.
pub fn amounts(stake_units: u64, fee_bps: u16, price_x100: u16, rounds_up: bool) -> Amounts {
    let fee = fee_of(stake_units, fee_bps, rounds_up);
    let net = stake_units - fee;
    let pay = payout(net, price_x100);
    Amounts { fee, pay, liability: pay - net }
}

/// The fee an order allows: the rate must sit within both the vault's ceiling and the order's own limit, and so
/// must the fee actually charged after rounding (BSC finding A-03).
pub fn fee_within(stake_units: u64, fee_bps: u16, ceiling_bps: u16, order_max_fee_bps: u16, rounds_up: bool) -> bool {
    let max_bps = ceiling_bps.min(order_max_fee_bps);
    let fee = fee_of(stake_units, fee_bps, rounds_up);
    fee_bps <= max_bps && fee as u128 * BPS as u128 <= stake_units as u128 * max_bps as u128
}

/// Whether one more stake keeps a player within their daily loss limit. Today's net loss counts, a day in profit
/// counts as nothing (BSC finding A-15), and every open stake counts as already lost.
pub fn daily_loss_ok(same_day: bool, day_loss_units: i64, open_stake_units: u64, stake_units: u64, limit_units: u64) -> bool {
    let loss_so_far: i128 = if same_day && day_loss_units > 0 { day_loss_units as i128 } else { 0 };
    loss_so_far + open_stake_units as i128 + stake_units as i128 <= limit_units as i128
}

/// The day a moment falls on, for the daily loss limit: days start at `day_offset_s` past midnight UTC, so an
/// offset of 8 hours makes days start at midnight UTC+8.
pub fn day_of(unix_s: i64, day_offset_s: i64) -> i64 {
    (unix_s + day_offset_s).div_euclid(86_400)
}

/// How a settled trade moves money, in units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settlement {
    /// Back to the player's balance.
    pub back: u64,
    /// Into the house's free money, on top of the released liability's return.
    pub house_gain: u64,
    /// To the fees.
    pub fee: u64,
    /// House liability no longer locked.
    pub release: u64,
    /// The player's net loss on the trade, for the daily tally: negative on a win.
    pub loss: i64,
}

/// `_settle` on BSC. A win pays the payout and keeps the fee; a loss gives the house the stake less the fee plus
/// the liability it had locked, and keeps the fee; a tie or a void returns the whole stake, fee included.
/// Money is conserved: stake + liability = back + house_gain + fee.
pub fn settle(outcome: Outcome, stake_units: u64, fee_bps: u16, price_x100: u16, rounds_up: bool) -> Settlement {
    let a = amounts(stake_units, fee_bps, price_x100, rounds_up);
    let (back, house_gain, fee) = match outcome {
        Outcome::Won => (a.pay, 0, a.fee),
        Outcome::Lost => (0, a.liability + (stake_units - a.fee), a.fee),
        Outcome::Tied | Outcome::Void | Outcome::NotYet => (stake_units, a.liability, 0),
    };
    Settlement { back, house_gain, fee, release: a.liability, loss: stake_units as i64 - back as i64 }
}

/// The bytes before a reading's line in what the oracle signs:
/// `tag[8] ‖ event_id u64 ‖ market_id u64 ‖ seq u64 ‖ clock i64`, little-endian. The 8-byte tag names the vault, its
/// program and its cluster, so a reading signed for one never verifies on another; the event id names the event the
/// reading is of (InstantVault v1: one pool per event), so it serves only that event's trades. The rule module still
/// receives only the `Reading`.
pub const READING_HEADER_LEN: usize = 40;

/// The longest message the oracle signs: the header and a 32-byte line.
pub const READING_MESSAGE_MAX: usize = READING_HEADER_LEN + MAX_LINE;

/// The domain the vault's tag is hashed under (InstantVault v1).
pub const READING_DOMAIN: &[u8] = b"instant-vault/1/reading";

/// A reading as the oracle signs it: the event it is a reading of, and the module-facing reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EventReading {
    pub event_id: u64,
    pub reading: Reading,
}

/// The bytes the oracle signs for a reading of `event_id`, and how many of the 72 are used.
pub fn reading_message(tag: [u8; 8], event_id: u64, r: &Reading) -> ([u8; READING_MESSAGE_MAX], usize) {
    let mut m = [0u8; READING_MESSAGE_MAX];
    m[0..8].copy_from_slice(&tag);
    m[8..16].copy_from_slice(&event_id.to_le_bytes());
    m[16..24].copy_from_slice(&r.market_id.to_le_bytes());
    m[24..32].copy_from_slice(&r.seq.to_le_bytes());
    m[32..40].copy_from_slice(&r.clock.to_le_bytes());
    let n = r.line_len as usize;
    m[40..40 + n].copy_from_slice(r.line());
    (m, READING_HEADER_LEN + n)
}

/// A signed message read back: its tag and its event's reading, or None unless it is one reading's bytes with a line
/// of 1 to 32 bytes.
pub fn parse_reading_message(m: &[u8]) -> Option<([u8; 8], EventReading)> {
    if m.len() <= READING_HEADER_LEN || m.len() > READING_MESSAGE_MAX {
        return None;
    }
    let word = |i: usize| -> [u8; 8] { m[i..i + 8].try_into().unwrap() };
    let r = Reading::new(
        u64::from_le_bytes(word(16)),
        u64::from_le_bytes(word(24)),
        i64::from_le_bytes(word(32)),
        &m[READING_HEADER_LEN..],
    )?;
    Some((word(0), EventReading { event_id: u64::from_le_bytes(word(8)), reading: r }))
}

#[cfg(test)]
mod tests;
