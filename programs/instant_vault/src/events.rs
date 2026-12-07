//! Events, all emitted with `emit_cpi!` so they survive log truncation: indexers read them from the transaction's
//! inner instructions. Money is in token base units unless a field says units.
//!
//! The batch instructions emit one event per batch, holding one item per trade with the fields of BSC's per-trade
//! event of the same name. One event per trade would cost a CPI per trade against the 64-entry instruction trace.
//! `index` is the item's position in the batch, as on BSC.

use anchor_lang::prelude::*;

#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct TradeOpened {
    pub index: u16,
    pub trade_id: [u8; 16],
    pub wallet: Pubkey,
    pub session_key: Pubkey,
    pub module: u32,
    pub market_id: u64,
    pub side: u8,
    pub stake_units: u64,
    pub price_x100: u16,
    pub fee_bps: u16,
    pub epoch: u32,
    pub state: [u8; 32],
    pub deadline: i64,
}

/// An order that did not open. Nothing of it was taken. `why` is `instant_rules::Refusal`; `code` is the module's
/// own when `why` is `ModuleRefused`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct OrderRejected {
    pub index: u16,
    pub trade_id: [u8; 16],
    pub wallet: Pubkey,
    pub why: u8,
    pub code: u16,
}

/// `outcome` is 1 won, 2 lost, 3 tied, as on BSC. A void is a `TradeVoided`.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct TradeSettled {
    pub index: u16,
    pub trade_id: [u8; 16],
    pub wallet: Pubkey,
    pub outcome: u8,
    pub returned: u64,
    pub fee: u64,
}

/// A trade returned whole: by the operator (`void_trades`) or because its module proved it could not be fairly
/// decided (`settle_trades`, e.g. `late_tick`).
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct TradeVoided {
    pub index: u16,
    pub trade_id: [u8; 16],
    pub wallet: Pubkey,
    pub reason: [u8; 32],
    pub returned: u64,
}

/// A trade a settle or void named that was already final (a retried batch) or handed back by its player's exit.
/// Nothing changed.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug, PartialEq, Eq)]
pub struct TradeSkipped {
    pub index: u16,
    pub trade_id: [u8; 16],
    pub wallet: Pubkey,
    pub why: u8,
}

#[event]
pub struct OpenBatch {
    pub vault: Pubkey,
    pub opened: Vec<TradeOpened>,
    pub rejected: Vec<OrderRejected>,
}

#[event]
pub struct SettleBatch {
    pub vault: Pubkey,
    pub settled: Vec<TradeSettled>,
    pub voided: Vec<TradeVoided>,
    pub skipped: Vec<TradeSkipped>,
}

#[event]
pub struct VoidBatch {
    pub vault: Pubkey,
    pub voided: Vec<TradeVoided>,
    pub skipped: Vec<TradeSkipped>,
}

#[event]
pub struct VaultInitialized {
    pub vault: Pubkey,
    pub id: u64,
    pub admin: Pubkey,
    pub operator: Pubkey,
    pub oracle: Pubkey,
    pub guardian: Pubkey,
    pub mint: Pubkey,
    pub fee_recipient: Pubkey,
    pub tag: [u8; 8],
}

#[event]
pub struct Authorised {
    pub vault: Pubkey,
    pub wallet: Pubkey,
    pub session_key: Pubkey,
    pub balance_cap: u64,
    pub per_trade_max_units: u64,
    pub daily_loss_units: u64,
    pub valid_until: i64,
}

#[event]
pub struct Revoked {
    pub vault: Pubkey,
    pub wallet: Pubkey,
    pub session_key: Pubkey,
}

#[event]
pub struct Deposited {
    pub vault: Pubkey,
    pub wallet: Pubkey,
    pub amount: u64,
    pub balance: u64,
}

#[event]
pub struct Withdrawn {
    pub vault: Pubkey,
    pub wallet: Pubkey,
    pub by: Pubkey,
    pub amount: u64,
}

#[event]
pub struct Exited {
    pub vault: Pubkey,
    pub wallet: Pubkey,
    pub amount: u64,
    pub refunded_stake: u64,
    pub new_epoch: u32,
}

#[event]
pub struct PlayerClosed {
    pub vault: Pubkey,
    pub wallet: Pubkey,
}

#[event]
pub struct HouseFunded {
    pub vault: Pubkey,
    pub from: Pubkey,
    pub amount: u64,
}

#[event]
pub struct HouseWithdrawn {
    pub vault: Pubkey,
    pub to: Pubkey,
    pub amount: u64,
}

#[event]
pub struct FeeBpsSet {
    pub vault: Pubkey,
    pub fee_bps: u16,
}

#[event]
pub struct FeeRecipientSet {
    pub vault: Pubkey,
    pub fee_recipient: Pubkey,
}

#[event]
pub struct FeesWithdrawn {
    pub vault: Pubkey,
    pub to: Pubkey,
    pub amount: u64,
}

#[event]
pub struct AdminProposed {
    pub vault: Pubkey,
    pub pending_admin: Pubkey,
}

#[event]
pub struct AdminTransferred {
    pub vault: Pubkey,
    pub previous_admin: Pubkey,
    pub new_admin: Pubkey,
}

#[event]
pub struct Paused {
    pub vault: Pubkey,
    pub by: Pubkey,
}

#[event]
pub struct Unpaused {
    pub vault: Pubkey,
    pub by: Pubkey,
}

#[event]
pub struct KeyChangeProposed {
    pub vault: Pubkey,
    pub role: u8,
    pub current: Pubkey,
    pub proposed: Pubkey,
    pub eta: i64,
}

#[event]
pub struct KeyChangeCancelled {
    pub vault: Pubkey,
    pub role: u8,
    pub proposed: Pubkey,
}

#[event]
pub struct KeyChanged {
    pub vault: Pubkey,
    pub role: u8,
    pub previous: Pubkey,
    pub current: Pubkey,
}

#[event]
pub struct ModuleProposed {
    pub vault: Pubkey,
    pub id: u32,
    pub program: Pubkey,
    pub program_slot: u64,
    pub eta: i64,
}

#[event]
pub struct ModuleProposalCancelled {
    pub vault: Pubkey,
    pub id: u32,
}

#[event]
pub struct ModuleAdded {
    pub vault: Pubkey,
    pub id: u32,
    pub program: Pubkey,
    pub program_slot: u64,
}

#[event]
pub struct ModuleClosed {
    pub vault: Pubkey,
    pub id: u32,
    pub by: Pubkey,
}

#[event]
pub struct ModuleReopened {
    pub vault: Pubkey,
    pub id: u32,
}
