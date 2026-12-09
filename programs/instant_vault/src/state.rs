use anchor_lang::prelude::*;

use crate::constants::*;

/// A key change the admin has proposed: the new key and the earliest time it can take effect.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Copy, Default, InitSpace, Debug, PartialEq, Eq)]
pub struct PendingKey {
    pub key: Pubkey,
    pub eta: i64,
}

/// A vault instance: keys, settings, and the books of the treasury and the fees. Money amounts are token base units;
/// trade amounts are units (cents), and `unit` converts between them. Batches read it and never write it, so trades
/// of different events run in parallel; only admin, allocator and guardian actions and fee sweeps write it.
#[account]
#[derive(InitSpace, Debug)]
pub struct Vault {
    pub id: u64,
    /// Funds and withdraws the treasury, sets the fee and its recipient, proposes keys and modules, unpauses.
    pub admin: Pubkey,
    /// The admin proposed by `transfer_admin`; it takes the role with `accept_admin`. Zero when none.
    pub pending_admin: Pubkey,
    /// Sends every batch, authorises players, deposits and withdraws for them. Pays every fee and rent.
    pub operator: Pubkey,
    /// The ed25519 key every reading must be signed by.
    pub oracle: Pubkey,
    /// Pauses deposits and fills, and closes modules.
    pub guardian: Pubkey,
    /// Moves free money between the treasury and pools: opens, tops up, sweeps and closes them. Never the operator's
    /// or the oracle's key.
    pub allocator: Pubkey,
    /// Proposed replacements for the operator, the oracle, the guardian and the allocator, in `ROLE_*` order.
    pub pending_keys: [PendingKey; ROLES],
    /// The token account fees are paid to.
    pub fee_recipient: Pubkey,
    pub mint: Pubkey,
    /// The vault's token account.
    pub tokens: Pubkey,
    /// Names this vault, its program and its cluster inside every signed reading.
    pub tag: [u8; 8],
    /// Token base units in one unit (one cent): 10,000 for USDC.
    pub unit: u64,
    /// The fee ceiling in force for trades opened from now on, at most `fee_limit_bps`.
    pub fee_bps: u16,
    /// The highest fee ceiling the vault will ever take, fixed at initialize.
    pub fee_limit_bps: u16,
    pub fee_rounds_up: bool,
    /// The highest price a trade may fill at, × 100.
    pub max_price_x100: u16,
    /// How long the operator may stay silent (its heartbeat), or a player's newest trade stay open, before the player
    /// can exit.
    pub silence_s: u32,
    /// Where days start for the daily loss limit, in seconds past midnight UTC.
    pub day_offset_s: u32,
    /// Seconds between proposing a key or a module and it taking effect.
    pub key_change_delay_s: u32,
    /// Free money that backs no event (the launch vault's house): the admin funds and withdraws it, the allocator
    /// moves it to and from pools.
    pub treasury: u64,
    /// The fee balance: pools' fees reach it when a pool is swept or closed; `withdraw_fees` pays it out.
    pub fees: u64,
    pub paused: bool,
    pub bump: u8,
    pub tokens_bump: u8,
    pub heartbeat_bump: u8,
}

impl Vault {
    pub fn key_of(&self, role: u8) -> Pubkey {
        match role {
            ROLE_OPERATOR => self.operator,
            ROLE_ORACLE => self.oracle,
            ROLE_GUARDIAN => self.guardian,
            _ => self.allocator,
        }
    }
}

/// One event's pool (InstantVault v1). The event's trades draw on it and on nothing else, so the event can lose at
/// most what it holds; all of the event's markets share it. Amounts are token base units, always whole units. It
/// exists while the pool is open; `close_pool` deletes it and returns its rent.
#[account]
#[derive(InitSpace, Debug)]
pub struct Pool {
    pub vault: Pubkey,
    /// The engine's id for the event: a race, a match. Never 0.
    pub event_id: u64,
    /// Who paid the account's rent; `close_pool` gives it back to them.
    pub payer: Pubkey,
    /// Money that backs no open trade of the event.
    pub free: u64,
    /// The worst case of the event's open trades, handed-back ones included until they are released.
    pub locked: u64,
    /// Fees of the event's settled trades, not yet moved to the vault's fee balance.
    pub fees: u64,
    /// The event's open trades, handed-back ones included until they are released.
    pub open_trades: u32,
    pub bump: u8,
}

/// When the operator last acted (InstantVault v1): its own `heartbeat`, `authorise`, `deposit` or `withdraw`. Batches no
/// longer refresh it, since they take the vault read-only; the operator sends a heartbeat on its own schedule.
#[account]
#[derive(InitSpace, Debug)]
pub struct Heartbeat {
    pub vault: Pubkey,
    pub last_operator_at: i64,
    pub bump: u8,
}

/// What a wallet lets one session key do. A zero key is an empty entry.
#[zero_copy]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Permission {
    pub session_key: Pubkey,
    /// Most the balance plus open stakes may reach after a deposit, in base units.
    pub balance_cap: u64,
    pub per_trade_max_units: u64,
    pub daily_loss_units: u64,
    /// Unix seconds; the key may trade until then, inclusive.
    pub valid_until: i64,
}

/// One trade, from fill to settlement, kept in its player's account. After it is final it stays as a tombstone until
/// its order's deadline has passed, so the same order can never fill twice; a stale one (handed back by an exit) stays
/// until its lock is released.
#[zero_copy]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TradeSlot {
    /// The engine's trade id.
    pub trade_id: [u8; 16],
    /// The event whose pool backs the trade.
    pub event_id: u64,
    pub market_id: u64,
    pub stake_units: u64,
    /// The order's deadline.
    pub deadline: i64,
    /// What the trade's module keeps for it.
    pub state: [u8; 32],
    pub module: u32,
    pub epoch: u32,
    pub price_x100: u16,
    pub fee_bps: u16,
    pub side: u8,
    pub status: u8,
    pub _pad: [u8; 2],
}

/// A player of one vault: the session keys their wallet has let trade for them, their free balance, what their open
/// trades stake and lock, their daily tally, and their trades.
#[account(zero_copy)]
#[derive(Debug)]
pub struct Player {
    pub vault: Pubkey,
    pub wallet: Pubkey,
    /// Who paid the account's rent; `close_player` gives it back to them.
    pub payer: Pubkey,
    /// Free money, in base units.
    pub balance: u64,
    pub open_stake_units: u64,
    pub open_liability_units: u64,
    pub last_open_at: i64,
    /// The day `day_loss_units` counts, and the net loss on it (negative when in profit).
    pub day: i64,
    pub day_loss_units: i64,
    /// Bumped by every exit.
    pub epoch: u32,
    pub bump: u8,
    pub _pad: [u8; 3],
    pub permissions: [Permission; MAX_PERMISSIONS],
    pub slots: [TradeSlot; TRADE_SLOTS],
}

impl Player {
    pub const SPACE: usize = 8 + core::mem::size_of::<Player>();

    /// The live permission of `key` at `now`.
    pub fn permission(&self, key: &Pubkey, now: i64) -> Option<&Permission> {
        if *key == Pubkey::default() {
            return None;
        }
        self.permissions.iter().find(|p| p.session_key == *key && p.valid_until >= now)
    }

    /// The slot holding `trade_id`, whatever its state.
    pub fn slot_of(&self, trade_id: &[u8; 16]) -> Option<usize> {
        self.slots.iter().position(|s| s.status != SLOT_EMPTY && s.trade_id == *trade_id)
    }

    /// A slot a new trade may take: an empty one first, else the final one whose deadline passed longest ago. A stale
    /// slot holds a lock in its pool until released, so it is never taken.
    pub fn free_slot(&self, now: i64) -> Option<usize> {
        if let Some(i) = self.slots.iter().position(|s| s.status == SLOT_EMPTY) {
            return Some(i);
        }
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.status == SLOT_FINAL && s.deadline < now)
            .min_by_key(|(_, s)| s.deadline)
            .map(|(i, _)| i)
    }

    /// Whether the account holds nothing a close would lose: no money, no open trade, no handed-back trade whose lock
    /// is still in its pool, no order still sendable.
    pub fn is_empty(&self, now: i64) -> bool {
        self.balance == 0
            && self.open_stake_units == 0
            && self.slots.iter().all(|s| s.status == SLOT_EMPTY || (s.status == SLOT_FINAL && s.deadline < now))
    }
}

/// A rule module's registry entry. It is never removed once added: a module is closed, never replaced, and its id
/// is never reused. A proposal that is cancelled is closed, so its id can be proposed again.
#[account]
#[derive(InitSpace, Debug)]
pub struct ModuleEntry {
    pub vault: Pubkey,
    pub id: u32,
    pub program: Pubkey,
    /// `MODULE_PROPOSED` or `MODULE_ADDED`.
    pub status: u8,
    /// Whether it opens new trades. Its open trades settle, void and exit either way.
    pub open: bool,
    /// When a proposal may be added.
    pub eta: i64,
    /// The program's last deploy slot when it was proposed; an immutable program never changes it.
    pub program_slot: u64,
    pub bump: u8,
}
