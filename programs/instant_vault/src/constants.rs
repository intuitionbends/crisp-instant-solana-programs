use anchor_lang::prelude::*;

/// A vault instance: settings, keys and the books of the house and the fees. Seeds: `vault`, id (u64 LE).
#[constant]
pub const VAULT_SEED: &[u8] = b"vault";

/// The vault's one token account, holding the house, every player's balance, every open stake and the fees.
/// Seeds: `tokens`, vault.
#[constant]
pub const TOKENS_SEED: &[u8] = b"tokens";

/// A player's record: permissions, balance, day tally and trade slots. Seeds: `player`, vault, wallet.
#[constant]
pub const PLAYER_SEED: &[u8] = b"player";

/// A rule module's registry entry. Seeds: `module`, vault, id (u32 LE).
#[constant]
pub const MODULE_SEED: &[u8] = b"module";

/// Session keys one wallet may have at a time (BSC: unbounded). Four covers a shared trading key, its replacement
/// during a rotation, and a device key.
pub const MAX_PERMISSIONS: usize = 4;

/// Trades one player may hold: open ones, and closed ones whose order could still be sent again.
pub const TRADE_SLOTS: usize = 8;

/// The most readings one trade may name for its module (BSC `MAX_READINGS_PER_TRADE`).
pub const MAX_READINGS_PER_TRADE: usize = 16;

/// The most signed readings one batch may carry.
pub const MAX_READINGS_PER_BATCH: usize = 48;

/// Seconds in a day, for the daily loss limit.
pub const DAY_S: i64 = 86_400;

/// The keys the admin can replace after `key_change_delay_s`, as BSC's `Role`.
pub const ROLE_OPERATOR: u8 = 0;
pub const ROLE_ORACLE: u8 = 1;
pub const ROLE_GUARDIAN: u8 = 2;

/// Trade slot states.
pub const SLOT_EMPTY: u8 = 0;
pub const SLOT_OPEN: u8 = 1;
/// Settled or voided.
pub const SLOT_FINAL: u8 = 2;
/// Handed back by the player's exit.
pub const SLOT_STALE: u8 = 3;

/// Module registry states.
pub const MODULE_PROPOSED: u8 = 1;
pub const MODULE_ADDED: u8 = 2;
