//! The batches the operator sends, with BSC's semantics (InstantVault v1, one pool per event):
//!
//! - `open_trades` fills orders. Each order is checked in the BSC vault's order (`_open`); one that fails is
//!   rejected on its own, takes nothing, and the batch goes on, so one player changing their own state cannot stop
//!   everyone else's trades (BSC audit A-01). A reading the oracle did not sign fails the whole batch.
//! - `settle_trades` asks each trade's module how it came out and moves the money. A trade already final is skipped,
//!   so a retried batch is harmless (A-02); a trade handed back by its player's exit is skipped too, and its lock goes
//!   back to its pool. Anything else that does not decide a trade means the operator sent a bad proof, and fails the
//!   batch with the item's index.
//! - `void_trades` returns trades whole with any non-zero reason, and never asks a module.
//!
//! **One event per batch.** Every batch names one event (`event_id`, once) and its pool account. Every order of an
//! open batch is of that event: the session key's signature covers the whole transaction, the batch's event included,
//! so the event is not repeated per order. A settle or void item of another event fails the transaction
//! (`WrongEvent`), as an operator bug and not a player refusal. A batch writes only its pool and its players, never the
//! vault, so batches of different events run in parallel, each paid by its own fee payer (never the operator, which
//! signs read-only). An open batch whose pool does not exist (never opened, or closed) refuses each order
//! `PoolClosed`, as BSC does for a missing pool.
//!
//! What is Solana's own: accounts after the named ones are first the batch's modules (pairs of registry entry and
//! program), then players and signers, which items name by index so that one account serves many items. Modules
//! are asked once per chunk rather than once per trade (a CPI per trade would hit the 64-entry instruction trace),
//! so a batch is checked in two passes: what does not depend on earlier items first, then, in order, each item's
//! full check in BSC's order with its module's answer. A trade lives in a slot of its player's account, so it costs
//! the transaction one account, not two.
//!
//! The batch path is written for the program heap (32 KB, never freed): items are read where they lie, module
//! requests are written into one reused buffer, answers are read in place, and each batch's event is written once
//! (`emit.rs`). That is what lets one transaction carry as many trades as its 4,096 bytes and 64 accounts allow.

use anchor_lang::{prelude::*, AccountDeserialize, AccountSerialize};
use instant_module_interface::{self as mi, Outcome};
use instant_rules::{amounts, daily_loss_ok, day_of, fee_within, settle, EventReading, Refusal, MIN_PRICE_X100};

use super::{base, check_players, now, player_mut, player_ref};
use crate::{
    constants::*,
    emit::*,
    error::VaultError,
    events::*,
    readings::batch_readings,
    registry::{call_module, load_modules, module_ix, ModuleRef, DECIDE_ANSWER_LEN, MAX_DECIDE_ITEMS, MAX_OPEN_ITEMS, OPEN_ANSWER_LEN},
    state::*,
};

/// One order, as the house fills it. The order's own fields (BSC's `Order`) are covered by the signature of the
/// session key named by `signer`, which signs the transaction: wallet (through `player`), module, market, side, stake,
/// lowest price, highest fee, terms, trade id (BSC's nonce and order digest) and deadline, and the batch's event, which
/// the transaction carries once for all its orders. `price_x100` and `fee_bps` are the house's for this trade; `entry`
/// indexes the batch's readings the module opens it on.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct Fill {
    pub trade_id: [u8; 16],
    /// Index of the player's account in the remaining accounts.
    pub player: u8,
    /// Index of the signing session key in the remaining accounts.
    pub signer: u8,
    pub module: u32,
    pub market_id: u64,
    pub side: u8,
    pub stake_units: u64,
    pub min_price_x100: u16,
    pub max_fee_bps: u16,
    pub terms: Vec<u8>,
    pub deadline: i64,
    pub price_x100: u16,
    pub fee_bps: u16,
    pub entry: Vec<u8>,
}

/// One open trade to settle: the evidence indexes the batch's readings its module decides it on.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct SettleItem {
    pub trade_id: [u8; 16],
    pub player: u8,
    pub evidence: Vec<u8>,
}

/// One open trade to return whole. `reason` is the engine's void reason as ASCII left-aligned in 32 bytes.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct VoidItem {
    pub trade_id: [u8; 16],
    pub player: u8,
    pub reason: [u8; 32],
}

#[event_cpi]
#[derive(Accounts)]
pub struct OpenTrades<'info> {
    pub operator: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator)]
    pub vault: Box<Account<'info, Vault>>,
    /// CHECK: the batch event's pool, at `["pool", vault, event_id]`; it may not exist, which refuses every order
    /// `PoolClosed`. `load_pool` checks its address, its owner and its contents.
    #[account(mut)]
    pub pool: UncheckedAccount<'info>,
    /// CHECK: the instructions sysvar; `batch_readings` checks its address.
    pub instructions: UncheckedAccount<'info>,
}

#[event_cpi]
#[derive(Accounts)]
#[instruction(event_id: u64)]
pub struct SettleTrades<'info> {
    pub operator: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator)]
    pub vault: Box<Account<'info, Vault>>,
    /// The batch event's pool. It exists: it cannot close while it has an open trade.
    #[account(mut, has_one = vault @ VaultError::BadAccounts, seeds = [POOL_SEED, vault.key().as_ref(), &event_id.to_le_bytes()], bump = pool.bump)]
    pub pool: Box<Account<'info, Pool>>,
    /// CHECK: the instructions sysvar; `batch_readings` checks its address.
    pub instructions: UncheckedAccount<'info>,
}

#[event_cpi]
#[derive(Accounts)]
#[instruction(event_id: u64)]
pub struct VoidTrades<'info> {
    pub operator: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, has_one = vault @ VaultError::BadAccounts, seeds = [POOL_SEED, vault.key().as_ref(), &event_id.to_le_bytes()], bump = pool.bump)]
    pub pool: Box<Account<'info, Pool>>,
}

/// Why the readings an item names cannot serve it, if they cannot: each must be in the batch and a reading of the
/// trade's event and market (BSC `_gather`).
fn readings_refusal(idx: &[u8], readings: &[EventReading], event_id: u64, market_id: u64) -> Option<Refusal> {
    if idx.len() > MAX_READINGS_PER_TRADE {
        return Some(Refusal::BadReadingIndex);
    }
    for &i in idx {
        match readings.get(i as usize) {
            None => return Some(Refusal::BadReadingIndex),
            Some(r) if r.event_id != event_id || r.reading.market_id != market_id => return Some(Refusal::WrongMarket),
            Some(_) => {}
        }
    }
    None
}

/// Writes an item's readings into a module request: their count, then each (the module sees only the reading).
fn put_readings(buf: &mut Vec<u8>, idx: &[u8], readings: &[EventReading]) {
    buf.push(idx.len() as u8);
    for &i in idx {
        readings[i as usize].reading.encode_into(buf);
    }
}

/// The open batch's pool, if it is open: an account of this program, a `Pool` of this vault and event, at its PDA,
/// and writable. If nothing of this program is at the address, the address must still be the event's PDA, and the
/// pool is closed.
fn load_pool(ai: &AccountInfo, vault: &Pubkey, event_id: u64, program_id: &Pubkey) -> Result<Option<Pool>> {
    require!(event_id != 0, VaultError::BadEventId);
    let id = event_id.to_le_bytes();
    if *ai.owner == *program_id && !ai.data_is_empty() {
        let pool = Pool::try_deserialize(&mut &ai.try_borrow_data()?[..])?;
        require!(pool.vault == *vault && pool.event_id == event_id && ai.is_writable, VaultError::BadAccounts);
        let key = Pubkey::create_program_address(&[POOL_SEED, vault.as_ref(), &id, &[pool.bump]], program_id)
            .map_err(|_| error!(VaultError::BadAccounts))?;
        require_keys_eq!(key, *ai.key, VaultError::BadAccounts);
        Ok(Some(pool))
    } else {
        let (key, _) = Pubkey::find_program_address(&[POOL_SEED, vault.as_ref(), &id], program_id);
        require_keys_eq!(key, *ai.key, VaultError::BadAccounts);
        Ok(None)
    }
}

/// Writes an open batch's pool back.
fn store_pool(ai: &AccountInfo, pool: &Pool) -> Result<()> {
    let mut data = ai.try_borrow_mut_data()?;
    let mut w: &mut [u8] = &mut data;
    pool.try_serialize(&mut w)
}

// ---------------------------------------------------------------------------------------------------------- fill

/// What the first pass learns about an order.
#[derive(Clone, Copy)]
struct OrderFacts {
    /// The signing key's live permission: per-trade maximum and daily loss limit, in units.
    permission: Option<(u64, u64)>,
    module: Option<u8>,
    /// Why its entry readings cannot serve, if they cannot.
    entry: Option<Refusal>,
}

/// The vault's settings an order is checked against, read once, and whether the batch's pool is open.
struct Book {
    now: i64,
    day: i64,
    unit: u64,
    ceiling_bps: u16,
    rounds_up: bool,
    max_price_x100: u16,
    pool_open: bool,
}

/// Whether an order passes every check before the module that depends on nothing earlier in the batch, so that its
/// module is worth asking.
fn reaches_module(f: &Fill, o: &OrderFacts, b: &Book, mods: &[ModuleRef]) -> bool {
    let Some((per_trade, _)) = o.permission else { return false };
    f.deadline >= b.now
        && f.stake_units != 0
        && f.stake_units.checked_mul(b.unit).is_some()
        && f.stake_units <= per_trade
        && f.price_x100 >= f.min_price_x100
        && (MIN_PRICE_X100..=b.max_price_x100).contains(&f.price_x100)
        && fee_within(f.stake_units, f.fee_bps, b.ceiling_bps, f.max_fee_bps, b.rounds_up)
        && b.pool_open
        && o.module.is_some_and(|m| mods[m as usize].open)
        && o.entry.is_none()
        && f.terms.len() <= mi::MAX_TERMS
}

/// The full check of one order, in BSC's order, against its player as the batch has left them: the slot it takes,
/// the liability it locks and the state its module keeps; or why not, with the module's code.
#[allow(clippy::too_many_arguments)]
fn check_fill(
    f: &Fill,
    o: &OrderFacts,
    p: &Player,
    b: &Book,
    room_units: u64,
    mods: &[ModuleRef],
    answer: Option<mi::OpenAnswer>,
) -> core::result::Result<(usize, u64, [u8; 32]), (Refusal, u16)> {
    let no = |r: Refusal| Err((r, 0));
    if f.deadline < b.now {
        return no(Refusal::Expired);
    }
    let Some(stake) = f.stake_units.checked_mul(b.unit).filter(|_| f.stake_units != 0) else {
        return no(Refusal::BadStake);
    };
    if p.slot_of(&f.trade_id).is_some() {
        return no(Refusal::Duplicate);
    }
    let Some((per_trade, daily)) = o.permission else {
        return no(Refusal::NoPermission);
    };
    if f.stake_units > per_trade {
        return no(Refusal::OverPerTradeMax);
    }
    if f.price_x100 < f.min_price_x100 {
        return no(Refusal::PriceBelowMin);
    }
    if f.price_x100 < MIN_PRICE_X100 || f.price_x100 > b.max_price_x100 {
        return no(Refusal::PriceOutOfRange);
    }
    if !fee_within(f.stake_units, f.fee_bps, b.ceiling_bps, f.max_fee_bps, b.rounds_up) {
        return no(Refusal::FeeTooHigh);
    }
    if p.balance < stake {
        return no(Refusal::BalanceShort);
    }
    // Today's profit does not buy room past the limit: open stakes may outlive midnight (A-15).
    if !daily_loss_ok(p.day == b.day, p.day_loss_units, p.open_stake_units, f.stake_units, daily) {
        return no(Refusal::DailyLossLimit);
    }
    if !b.pool_open {
        return no(Refusal::PoolClosed);
    }
    let liability = amounts(f.stake_units, f.fee_bps, f.price_x100, b.rounds_up).liability;
    if liability > room_units {
        return no(Refusal::HouseShort);
    }
    let Some(slot) = p.free_slot(b.now) else {
        return no(Refusal::NoTradeSlot);
    };
    let Some(m) = o.module else {
        return no(Refusal::UnknownModule);
    };
    if !mods[m as usize].open {
        return no(Refusal::ModuleClosed);
    }
    if let Some(why) = o.entry {
        return no(why);
    }
    match answer {
        Some(a) if a.refusal == 0 => Ok((slot, liability, a.state)),
        Some(a) => Err((Refusal::ModuleRefused, a.refusal)),
        None => no(Refusal::ModuleFailed),
    }
}

/// What became of an order.
enum Filled {
    Opened { state: [u8; 32], epoch: u32 },
    Rejected { why: u8, code: u16 },
}

pub fn handle_open_trades<'info>(
    ctx: Context<'info, OpenTrades<'info>>,
    event_id: u64,
    modules: u8,
    fills: Vec<Fill>,
) -> Result<()> {
    let program_id = ctx.program_id;
    let vault_key = ctx.accounts.vault.key();
    require!(!ctx.accounts.vault.paused, VaultError::IsPaused);
    let mut pool = load_pool(&ctx.accounts.pool, &vault_key, event_id, program_id)?;
    let readings = batch_readings(&ctx.accounts.instructions, &ctx.accounts.vault)?;
    let ra = ctx.remaining_accounts;
    let first = 2 * modules as usize;
    let mods = load_modules(ra, modules as usize, &vault_key, program_id)?;
    check_players(ra, first, fills.iter().map(|f| f.player), &vault_key, program_id)?;
    for f in &fills {
        require!((f.signer as usize) >= first && (f.signer as usize) < ra.len(), VaultError::BadAccounts);
    }

    let v = &ctx.accounts.vault;
    let t = now()?;
    let book = Book {
        now: t,
        day: day_of(t, v.day_offset_s as i64),
        unit: v.unit,
        ceiling_bps: v.fee_bps,
        rounds_up: v.fee_rounds_up,
        max_price_x100: v.max_price_x100,
        pool_open: pool.is_some(),
    };

    // First pass: what each order is, read before anything changes.
    let mut facts = Vec::with_capacity(fills.len());
    for f in &fills {
        let signer = &ra[f.signer as usize];
        let p = player_ref(&ra[f.player as usize])?;
        let permission = signer
            .is_signer
            .then(|| p.permission(signer.key, t).map(|q| (q.per_trade_max_units, q.daily_loss_units)))
            .flatten();
        facts.push(OrderFacts {
            permission,
            module: mods.iter().position(|m| m.id == f.module).map(|m| m as u8),
            entry: readings_refusal(&f.entry, &readings, event_id, f.market_id),
        });
    }

    // Each module is asked once per chunk about the orders that reach it.
    let mut answers: Vec<Option<mi::OpenAnswer>> = vec![None; fills.len()];
    let mut picks: Vec<u16> = Vec::with_capacity(fills.len());
    for (m, module) in mods.iter().enumerate() {
        picks.clear();
        picks.extend((0..fills.len() as u16).filter(|&i| {
            let i = i as usize;
            facts[i].module == Some(m as u8) && reaches_module(&fills[i], &facts[i], &book, &mods)
        }));
        if picks.is_empty() {
            continue;
        }
        let mut ix = module_ix(module.program, 2 + picks.len().min(MAX_OPEN_ITEMS) * 72);
        for chunk in picks.chunks(MAX_OPEN_ITEMS) {
            ix.data.clear();
            ix.data.push(mi::OPEN);
            ix.data.push(chunk.len() as u8);
            for &i in chunk {
                let f = &fills[i as usize];
                ix.data.extend_from_slice(&f.market_id.to_le_bytes());
                ix.data.push(f.side);
                ix.data.push(f.terms.len() as u8);
                ix.data.extend_from_slice(&f.terms);
                put_readings(&mut ix.data, &f.entry, &readings);
            }
            if let Some(d) = call_module(module.program, &ix, chunk.len() * OPEN_ANSWER_LEN)? {
                for (k, &i) in chunk.iter().enumerate() {
                    let c = &d[k * OPEN_ANSWER_LEN..(k + 1) * OPEN_ANSWER_LEN];
                    answers[i as usize] = Some(mi::OpenAnswer { refusal: u16::from_le_bytes([c[0], c[1]]), state: c[2..].try_into().unwrap() });
                }
            }
        }
    }

    // Second pass, in order: each order's full check against its player as the batch has left them.
    let free_units = pool.as_ref().map_or(0, |p| p.free / book.unit);
    let mut lock_units: u64 = 0;
    let mut results = Vec::with_capacity(fills.len());
    for (i, f) in fills.iter().enumerate() {
        let mut p = player_mut(&ra[f.player as usize])?;
        match check_fill(f, &facts[i], &p, &book, free_units - lock_units, &mods, answers[i]) {
            Err((why, code)) => results.push(Filled::Rejected { why: why as u8, code }),
            Ok((slot, liability, state)) => {
                p.balance -= base(f.stake_units, book.unit)?;
                p.open_stake_units = p.open_stake_units.checked_add(f.stake_units).ok_or(VaultError::Overflow)?;
                p.open_liability_units = p.open_liability_units.checked_add(liability).ok_or(VaultError::Overflow)?;
                p.last_open_at = t;
                let epoch = p.epoch;
                p.slots[slot] = TradeSlot {
                    trade_id: f.trade_id,
                    event_id,
                    market_id: f.market_id,
                    stake_units: f.stake_units,
                    deadline: f.deadline,
                    state,
                    module: f.module,
                    epoch,
                    price_x100: f.price_x100,
                    fee_bps: f.fee_bps,
                    side: f.side,
                    status: SLOT_OPEN,
                    _pad: [0; 2],
                };
                lock_units += liability;
                results.push(Filled::Opened { state, epoch });
            }
        }
    }

    // The pool moves once for the whole batch; the vault not at all.
    let opened_n = results.iter().filter(|r| matches!(r, Filled::Opened { .. })).count();
    if let Some(pool) = pool.as_mut() {
        if opened_n > 0 {
            let lock = base(lock_units, book.unit)?;
            pool.free = pool.free.checked_sub(lock).ok_or(VaultError::Overflow)?;
            pool.locked = pool.locked.checked_add(lock).ok_or(VaultError::Overflow)?;
            pool.open_trades = pool.open_trades.checked_add(opened_n as u32).ok_or(VaultError::Overflow)?;
            store_pool(&ctx.accounts.pool, pool)?;
        }
    }

    // One event for the batch, written once.
    let rejected_n = results.len() - opened_n;
    let mut ev = EventBuf::new::<OpenBatch>(32 + 8 + 4 + opened_n * TRADE_OPENED_LEN + 4 + rejected_n * ORDER_REJECTED_LEN);
    ev.put(&vault_key)?;
    ev.put(&event_id)?;
    ev.len_prefix(opened_n);
    for (i, (f, r)) in fills.iter().zip(results.iter()).enumerate() {
        if let Filled::Opened { state, epoch } = r {
            let wallet = player_ref(&ra[f.player as usize])?.wallet;
            ev.put(&TradeOpened {
                index: i as u16,
                trade_id: f.trade_id,
                wallet,
                session_key: *ra[f.signer as usize].key,
                module: f.module,
                market_id: f.market_id,
                side: f.side,
                stake_units: f.stake_units,
                price_x100: f.price_x100,
                fee_bps: f.fee_bps,
                epoch: *epoch,
                state: *state,
                deadline: f.deadline,
            })?;
        }
    }
    ev.len_prefix(rejected_n);
    for (i, (f, r)) in fills.iter().zip(results.iter()).enumerate() {
        if let Filled::Rejected { why, code } = r {
            let wallet = player_ref(&ra[f.player as usize])?.wallet;
            ev.put(&OrderRejected { index: i as u16, trade_id: f.trade_id, wallet, why: *why, code: *code })?;
        }
    }
    ev.emit(&ctx.accounts.event_authority.to_account_info())
}

// -------------------------------------------------------------------------------------------------------- settle

fn refuse_settle(i: usize, why: Refusal, code: u16) -> Error {
    msg!("SettleRefused index={} why={} code={}", i, why as u8, code);
    error!(VaultError::SettleRefused)
}

/// What the first pass learns about a trade to settle.
#[derive(Clone, Copy)]
enum SettleFacts {
    Skip(Refusal),
    /// Handed back by its player's exit: its lock goes back to the pool.
    Stale,
    Live { module: u8 },
}

/// What became of a trade a batch named.
enum Ended {
    Settled { outcome: u8, returned: u64, fee: u64 },
    Voided { reason: [u8; 32], returned: u64 },
    Skipped { why: u8 },
    /// Handed back by an exit, now released: skipped as `StaleTrade`, its lock (base units) back to the pool.
    Released { released: u64 },
}

/// A batch's money for its pool, in units, as the launch vault moved its house: `gain` goes to free money (a settled
/// trade's `house_gain` already holds its lock coming back, where it does; a void or a release adds its lock
/// explicitly), `release` comes off locked money, `fees` go to the pool's fees.
#[derive(Default)]
struct PoolMoves {
    gain: u64,
    release: u64,
    fees: u64,
    /// Trades that stopped counting as open.
    ended: u32,
}

impl PoolMoves {
    /// A trade whose lock goes back to free money whole: a void, or a handed-back trade's release.
    fn unlock(&mut self, liability: u64) -> Result<()> {
        self.release = self.release.checked_add(liability).ok_or(VaultError::Overflow)?;
        self.gain = self.gain.checked_add(liability).ok_or(VaultError::Overflow)?;
        self.ended += 1;
        Ok(())
    }

    fn apply(&self, pool: &mut Pool, unit: u64) -> Result<()> {
        pool.locked = pool.locked.checked_sub(base(self.release, unit)?).ok_or(VaultError::Overflow)?;
        pool.free = pool.free.checked_add(base(self.gain, unit)?).ok_or(VaultError::Overflow)?;
        pool.fees = pool.fees.checked_add(base(self.fees, unit)?).ok_or(VaultError::Overflow)?;
        pool.open_trades = pool.open_trades.checked_sub(self.ended).ok_or(VaultError::Overflow)?;
        Ok(())
    }
}

/// Releases a handed-back trade's lock: the slot becomes final, the pool gets the liability back. Base units.
fn release_slot(slot: &mut TradeSlot, moves: &mut PoolMoves, unit: u64, rounds_up: bool) -> Result<u64> {
    let liability = amounts(slot.stake_units, slot.fee_bps, slot.price_x100, rounds_up).liability;
    slot.status = SLOT_FINAL;
    moves.unlock(liability)?;
    base(liability, unit)
}

pub fn handle_settle_trades<'info>(
    ctx: Context<'info, SettleTrades<'info>>,
    event_id: u64,
    modules: u8,
    items: Vec<SettleItem>,
) -> Result<()> {
    let program_id = ctx.program_id;
    let vault_key = ctx.accounts.vault.key();
    let readings = batch_readings(&ctx.accounts.instructions, &ctx.accounts.vault)?;
    let ra = ctx.remaining_accounts;
    let first = 2 * modules as usize;
    let mods = load_modules(ra, modules as usize, &vault_key, program_id)?;
    check_players(ra, first, items.iter().map(|it| it.player), &vault_key, program_id)?;
    let v = &ctx.accounts.vault;
    let t = now()?;
    let (day, unit, rounds_up) = (day_of(t, v.day_offset_s as i64), v.unit, v.fee_rounds_up);

    // First pass: find each trade, its module and its evidence (BSC `_checkLive`, then `_moduleDecide`'s checks).
    let mut facts = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let p = player_ref(&ra[it.player as usize])?;
        let Some(k) = p.slot_of(&it.trade_id) else { return Err(refuse_settle(i, Refusal::UnknownTrade, 0)) };
        let slot = &p.slots[k];
        require!(slot.event_id == event_id, VaultError::WrongEvent);
        facts.push(match slot.status {
            SLOT_FINAL => SettleFacts::Skip(Refusal::AlreadyFinal),
            SLOT_STALE => SettleFacts::Stale,
            _ => {
                // A closed module still decides the trades opened under it.
                let Some(m) = mods.iter().position(|x| x.id == slot.module) else {
                    return Err(refuse_settle(i, Refusal::UnknownModule, 0));
                };
                if let Some(why) = readings_refusal(&it.evidence, &readings, slot.event_id, slot.market_id) {
                    return Err(refuse_settle(i, why, 0));
                }
                SettleFacts::Live { module: m as u8 }
            }
        });
    }

    let mut answers: Vec<Option<mi::DecideAnswer>> = vec![None; items.len()];
    let mut picks: Vec<u16> = Vec::with_capacity(items.len());
    for (m, module) in mods.iter().enumerate() {
        picks.clear();
        picks.extend((0..items.len() as u16).filter(|&i| matches!(facts[i as usize], SettleFacts::Live { module } if module == m as u8)));
        if picks.is_empty() {
            continue;
        }
        let mut ix = module_ix(module.program, 2 + picks.len().min(MAX_DECIDE_ITEMS) * 108);
        for chunk in picks.chunks(MAX_DECIDE_ITEMS) {
            ix.data.clear();
            ix.data.push(mi::DECIDE);
            ix.data.push(chunk.len() as u8);
            for &i in chunk {
                let it = &items[i as usize];
                let p = player_ref(&ra[it.player as usize])?;
                let slot = &p.slots[p.slot_of(&it.trade_id).unwrap()];
                ix.data.extend_from_slice(&slot.market_id.to_le_bytes());
                ix.data.push(slot.side);
                ix.data.extend_from_slice(&slot.state);
                put_readings(&mut ix.data, &it.evidence, &readings);
            }
            if let Some(d) = call_module(module.program, &ix, chunk.len() * DECIDE_ANSWER_LEN)? {
                for (k, &i) in chunk.iter().enumerate() {
                    let c = &d[k * DECIDE_ANSWER_LEN..(k + 1) * DECIDE_ANSWER_LEN];
                    answers[i as usize] =
                        Some(mi::DecideAnswer { outcome: c[0], refusal: u16::from_le_bytes([c[1], c[2]]), void_reason: c[3..].try_into().unwrap() });
                }
            }
        }
    }

    // Second pass, in order.
    let mut moves = PoolMoves::default();
    let mut ended = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        if let SettleFacts::Skip(why) = facts[i] {
            ended.push(Ended::Skipped { why: why as u8 });
            continue;
        }
        let mut p = player_mut(&ra[it.player as usize])?;
        let k = p.slot_of(&it.trade_id).ok_or_else(|| refuse_settle(i, Refusal::UnknownTrade, 0))?;
        // The same trade named twice: the first settled or released it.
        match p.slots[k].status {
            SLOT_OPEN => {}
            SLOT_STALE => {
                let released = release_slot(&mut p.slots[k], &mut moves, unit, rounds_up)?;
                ended.push(Ended::Released { released });
                continue;
            }
            _ => {
                ended.push(Ended::Skipped { why: Refusal::AlreadyFinal as u8 });
                continue;
            }
        }
        let a = answers[i].ok_or_else(|| refuse_settle(i, Refusal::ModuleFailed, 0))?;
        let outcome = Outcome::from_u8(a.outcome).ok_or_else(|| refuse_settle(i, Refusal::ModuleFailed, 0))?;
        if a.refusal != 0 || outcome == Outcome::NotYet {
            return Err(refuse_settle(i, Refusal::NotDecided, a.refusal));
        }
        if outcome == Outcome::Void && a.void_reason == [0u8; 32] {
            return Err(refuse_settle(i, Refusal::ModuleFailed, 0));
        }

        let slot = p.slots[k];
        let s = settle(outcome, slot.stake_units, slot.fee_bps, slot.price_x100, rounds_up);
        p.open_stake_units = p.open_stake_units.checked_sub(slot.stake_units).ok_or(VaultError::Overflow)?;
        p.open_liability_units = p.open_liability_units.checked_sub(s.release).ok_or(VaultError::Overflow)?;
        let back = base(s.back, unit)?;
        p.balance = p.balance.checked_add(back).ok_or(VaultError::Overflow)?;
        if p.day != day {
            p.day = day;
            p.day_loss_units = s.loss;
        } else {
            p.day_loss_units = p.day_loss_units.checked_add(s.loss).ok_or(VaultError::Overflow)?;
        }
        p.slots[k].status = SLOT_FINAL;
        moves.gain = moves.gain.checked_add(s.house_gain).ok_or(VaultError::Overflow)?;
        moves.release = moves.release.checked_add(s.release).ok_or(VaultError::Overflow)?;
        moves.fees = moves.fees.checked_add(s.fee).ok_or(VaultError::Overflow)?;
        moves.ended += 1;
        ended.push(if outcome == Outcome::Void {
            Ended::Voided { reason: a.void_reason, returned: back }
        } else {
            Ended::Settled { outcome: outcome as u8, returned: back, fee: base(s.fee, unit)? }
        });
    }

    moves.apply(&mut ctx.accounts.pool, unit)?;
    emit_ends::<SettleBatch>(&ctx.accounts.event_authority.to_account_info(), ra, &vault_key, event_id, &ended, |i| (items[i].trade_id, items[i].player), true)
}

/// Writes a settle or void batch's event: the vault and the event, then (for a settle) the settled, then the voided,
/// then the skipped, then the released, each a Borsh vector, as `SettleBatch` and `VoidBatch` declare them. A released
/// trade is also listed as skipped (`StaleTrade`), as on BSC.
#[allow(clippy::too_many_arguments)]
fn emit_ends<E: anchor_lang::Discriminator>(
    event_authority: &AccountInfo,
    ra: &[AccountInfo],
    vault: &Pubkey,
    event_id: u64,
    ended: &[Ended],
    item: impl Fn(usize) -> ([u8; 16], u8),
    with_settled: bool,
) -> Result<()> {
    let settled_n = ended.iter().filter(|e| matches!(e, Ended::Settled { .. })).count();
    let voided_n = ended.iter().filter(|e| matches!(e, Ended::Voided { .. })).count();
    let released_n = ended.iter().filter(|e| matches!(e, Ended::Released { .. })).count();
    let skipped_n = ended.len() - settled_n - voided_n;
    let body = 32 + 8 + 16
        + settled_n * TRADE_SETTLED_LEN
        + voided_n * TRADE_VOIDED_LEN
        + skipped_n * TRADE_SKIPPED_LEN
        + released_n * TRADE_RELEASED_LEN;
    let mut ev = EventBuf::new::<E>(body);
    ev.put(vault)?;
    ev.put(&event_id)?;
    let wallet = |i: usize| -> Result<Pubkey> { Ok(player_ref(&ra[item(i).1 as usize])?.wallet) };
    if with_settled {
        ev.len_prefix(settled_n);
        for (i, e) in ended.iter().enumerate() {
            if let Ended::Settled { outcome, returned, fee } = e {
                ev.put(&TradeSettled { index: i as u16, trade_id: item(i).0, wallet: wallet(i)?, outcome: *outcome, returned: *returned, fee: *fee })?;
            }
        }
    }
    ev.len_prefix(voided_n);
    for (i, e) in ended.iter().enumerate() {
        if let Ended::Voided { reason, returned } = e {
            ev.put(&TradeVoided { index: i as u16, trade_id: item(i).0, wallet: wallet(i)?, reason: *reason, returned: *returned })?;
        }
    }
    ev.len_prefix(skipped_n);
    for (i, e) in ended.iter().enumerate() {
        match e {
            Ended::Skipped { why } => ev.put(&TradeSkipped { index: i as u16, trade_id: item(i).0, wallet: wallet(i)?, why: *why })?,
            Ended::Released { .. } => ev.put(&TradeSkipped {
                index: i as u16,
                trade_id: item(i).0,
                wallet: wallet(i)?,
                why: Refusal::StaleTrade as u8,
            })?,
            _ => {}
        }
    }
    ev.len_prefix(released_n);
    for (i, e) in ended.iter().enumerate() {
        if let Ended::Released { released } = e {
            ev.put(&TradeReleased { index: i as u16, trade_id: item(i).0, wallet: wallet(i)?, released: *released })?;
        }
    }
    ev.emit(event_authority)
}

// ---------------------------------------------------------------------------------------------------------- void

fn refuse_void(i: usize, why: Refusal) -> Error {
    msg!("VoidRefused index={} why={}", i, why as u8);
    error!(VaultError::VoidRefused)
}

/// Returns each trade's whole stake, fee included, and releases its lock in the batch event's pool. The daily tally
/// does not move. A trade handed back by an exit is skipped (`StaleTrade`) and its lock released.
pub fn handle_void_trades<'info>(ctx: Context<'info, VoidTrades<'info>>, event_id: u64, items: Vec<VoidItem>) -> Result<()> {
    let program_id = ctx.program_id;
    let vault_key = ctx.accounts.vault.key();
    let ra = ctx.remaining_accounts;
    check_players(ra, 0, items.iter().map(|it| it.player), &vault_key, program_id)?;
    let (unit, rounds_up) = (ctx.accounts.vault.unit, ctx.accounts.vault.fee_rounds_up);
    let mut moves = PoolMoves::default();
    let mut ended = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        if it.reason == [0u8; 32] {
            return Err(refuse_void(i, Refusal::BadVoidReason));
        }
        let mut p = player_mut(&ra[it.player as usize])?;
        let k = p.slot_of(&it.trade_id).ok_or_else(|| refuse_void(i, Refusal::UnknownTrade))?;
        require!(p.slots[k].event_id == event_id, VaultError::WrongEvent);
        match p.slots[k].status {
            SLOT_OPEN => {}
            SLOT_STALE => {
                let released = release_slot(&mut p.slots[k], &mut moves, unit, rounds_up)?;
                ended.push(Ended::Released { released });
                continue;
            }
            _ => {
                ended.push(Ended::Skipped { why: Refusal::AlreadyFinal as u8 });
                continue;
            }
        }
        let slot = p.slots[k];
        let liability = amounts(slot.stake_units, slot.fee_bps, slot.price_x100, rounds_up).liability;
        let back = base(slot.stake_units, unit)?;
        p.open_stake_units = p.open_stake_units.checked_sub(slot.stake_units).ok_or(VaultError::Overflow)?;
        p.open_liability_units = p.open_liability_units.checked_sub(liability).ok_or(VaultError::Overflow)?;
        p.balance = p.balance.checked_add(back).ok_or(VaultError::Overflow)?;
        p.slots[k].status = SLOT_FINAL;
        moves.unlock(liability)?;
        ended.push(Ended::Voided { reason: it.reason, returned: back });
    }
    moves.apply(&mut ctx.accounts.pool, unit)?;
    emit_ends::<VoidBatch>(&ctx.accounts.event_authority.to_account_info(), ra, &vault_key, event_id, &ended, |i| (items[i].trade_id, items[i].player), false)
}
