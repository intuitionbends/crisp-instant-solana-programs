//! One pool per event (InstantVault v1). The allocator moves free money between the treasury and pools, and nothing
//! else: it opens a pool (creating its account, the allocator or a payer it names paying the rent), tops it up, sweeps
//! free money back (with the pool's fees to the fee balance), and closes it once it has no open trade and nothing
//! locked (deleting the account and returning its rent). No pool move transfers a token: the treasury and the pools are
//! the vault's own books. Amounts are token base units and must be whole units. All of it works while paused.
//!
//! `release_stale` is anyone's: it returns to its pool the lock of a trade its player's exit handed back, exactly as
//! the trade's own settle or void would have, and moves no money anywhere else.

use anchor_lang::prelude::*;
use instant_rules::amounts;

use super::base;
use crate::{constants::*, error::VaultError, events::*, state::*};

/// Whole units of `amount` base units, or `NotWholeUnits`.
fn whole(amount: u64, unit: u64) -> Result<()> {
    require!(amount % unit == 0, VaultError::NotWholeUnits);
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
#[instruction(event_id: u64)]
pub struct OpenPool<'info> {
    pub allocator: Signer<'info>,
    /// Pays the pool account's rent and gets it back when the pool closes: the allocator itself, or a payer it names.
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(mut, has_one = allocator @ VaultError::NotAllocator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(
        init,
        payer = payer,
        space = 8 + Pool::INIT_SPACE,
        seeds = [POOL_SEED, vault.key().as_ref(), &event_id.to_le_bytes()],
        bump,
    )]
    pub pool: Box<Account<'info, Pool>>,
    pub system_program: Program<'info, System>,
}

/// Opens the pool of `event_id` with `amount` from the treasury (may be 0). The event's trades can then lose at most
/// what it holds. A pool that is open already cannot be opened again (its account exists); a closed one can.
pub fn handle_open_pool<'info>(ctx: Context<'info, OpenPool<'info>>, event_id: u64, amount: u64) -> Result<()> {
    require!(event_id != 0, VaultError::BadEventId);
    let v = &mut ctx.accounts.vault;
    whole(amount, v.unit)?;
    require!(amount <= v.treasury, VaultError::InsufficientHouse);
    v.treasury -= amount;
    let vault_key = v.key();
    let p = &mut ctx.accounts.pool;
    p.vault = vault_key;
    p.event_id = event_id;
    p.payer = ctx.accounts.payer.key();
    p.free = amount;
    p.locked = 0;
    p.fees = 0;
    p.open_trades = 0;
    p.bump = ctx.bumps.pool;
    emit_cpi!(PoolOpened { vault: vault_key, event_id, by: ctx.accounts.allocator.key(), amount });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct MovePool<'info> {
    pub allocator: Signer<'info>,
    #[account(mut, has_one = allocator @ VaultError::NotAllocator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, has_one = vault @ VaultError::BadAccounts, seeds = [POOL_SEED, vault.key().as_ref(), &pool.event_id.to_le_bytes()], bump = pool.bump)]
    pub pool: Box<Account<'info, Pool>>,
}

/// Tops up an open pool with `amount` from the treasury.
pub fn handle_fund_pool<'info>(ctx: Context<'info, MovePool<'info>>, amount: u64) -> Result<()> {
    let v = &mut ctx.accounts.vault;
    whole(amount, v.unit)?;
    require!(amount <= v.treasury, VaultError::InsufficientHouse);
    v.treasury -= amount;
    let p = &mut ctx.accounts.pool;
    p.free = p.free.checked_add(amount).ok_or(VaultError::Overflow)?;
    emit_cpi!(PoolFunded { vault: v.key(), event_id: p.event_id, by: ctx.accounts.allocator.key(), amount });
    Ok(())
}

/// Moves `amount` of an open pool's free money back to the treasury (`u64::MAX` moves all of it, 0 none), and all its
/// accrued fees to the fee balance. Locked money never moves.
pub fn handle_sweep_pool<'info>(ctx: Context<'info, MovePool<'info>>, amount: u64) -> Result<()> {
    let v = &mut ctx.accounts.vault;
    let p = &mut ctx.accounts.pool;
    let amount = if amount == u64::MAX { p.free } else { amount };
    whole(amount, v.unit)?;
    require!(amount <= p.free, VaultError::InsufficientPool);
    let fees = p.fees;
    p.free -= amount;
    p.fees = 0;
    v.treasury = v.treasury.checked_add(amount).ok_or(VaultError::Overflow)?;
    v.fees = v.fees.checked_add(fees).ok_or(VaultError::Overflow)?;
    emit_cpi!(PoolSwept { vault: v.key(), event_id: p.event_id, by: ctx.accounts.allocator.key(), amount, fees });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct ClosePool<'info> {
    pub allocator: Signer<'info>,
    #[account(mut, has_one = allocator @ VaultError::NotAllocator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(
        mut,
        has_one = vault @ VaultError::BadAccounts,
        has_one = payer @ VaultError::BadAccounts,
        seeds = [POOL_SEED, vault.key().as_ref(), &pool.event_id.to_le_bytes()],
        bump = pool.bump,
        close = payer,
    )]
    pub pool: Box<Account<'info, Pool>>,
    /// CHECK: the account that paid the pool's rent (`pool.payer`); it gets it back.
    #[account(mut)]
    pub payer: UncheckedAccount<'info>,
}

/// Closes an open pool that has no open trade (handed-back ones included) and nothing locked: its free money goes back
/// to the treasury, its fees to the fee balance, and its account is deleted (rent back to whoever paid it).
pub fn handle_close_pool<'info>(ctx: Context<'info, ClosePool<'info>>) -> Result<()> {
    let p = &ctx.accounts.pool;
    require!(p.open_trades == 0 && p.locked == 0, VaultError::PoolBusy);
    let (event_id, amount, fees) = (p.event_id, p.free, p.fees);
    let v = &mut ctx.accounts.vault;
    v.treasury = v.treasury.checked_add(amount).ok_or(VaultError::Overflow)?;
    v.fees = v.fees.checked_add(fees).ok_or(VaultError::Overflow)?;
    emit_cpi!(PoolClosed { vault: v.key(), event_id, by: ctx.accounts.allocator.key(), amount, fees });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct ReleaseStale<'info> {
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, has_one = vault @ VaultError::BadAccounts, seeds = [POOL_SEED, vault.key().as_ref(), &pool.event_id.to_le_bytes()], bump = pool.bump)]
    pub pool: Box<Account<'info, Pool>>,
    #[account(mut)]
    pub player: AccountLoader<'info, Player>,
}

/// Returns to the pool the locks of the player's trades its exit handed back (`trade_ids`, all of the pool's event).
/// Anyone may call it, also while paused: it only moves the pool's money from locked to free, as the trades' own settle
/// or void would have. An already-final trade is skipped; an open one, a missing one or one of another event fails.
pub fn handle_release_stale<'info>(ctx: Context<'info, ReleaseStale<'info>>, trade_ids: Vec<[u8; 16]>) -> Result<()> {
    let vault_key = ctx.accounts.vault.key();
    let (unit, rounds_up) = (ctx.accounts.vault.unit, ctx.accounts.vault.fee_rounds_up);
    let event_id = ctx.accounts.pool.event_id;
    let mut released = Vec::with_capacity(trade_ids.len());
    let wallet;
    {
        let mut p = ctx.accounts.player.load_mut()?;
        require_keys_eq!(p.vault, vault_key, VaultError::BadAccounts);
        wallet = p.wallet;
        for id in &trade_ids {
            let k = p.slot_of(id).ok_or(VaultError::NotStale)?;
            let slot = &mut p.slots[k];
            require!(slot.event_id == event_id, VaultError::WrongEvent);
            match slot.status {
                SLOT_STALE => {
                    let liability = amounts(slot.stake_units, slot.fee_bps, slot.price_x100, rounds_up).liability;
                    slot.status = SLOT_FINAL;
                    released.push((*id, base(liability, unit)?));
                }
                SLOT_FINAL => {}
                _ => return err!(VaultError::NotStale),
            }
        }
    }
    let pool = &mut ctx.accounts.pool;
    for (_, amount) in &released {
        pool.locked = pool.locked.checked_sub(*amount).ok_or(VaultError::Overflow)?;
        pool.free = pool.free.checked_add(*amount).ok_or(VaultError::Overflow)?;
        pool.open_trades = pool.open_trades.checked_sub(1).ok_or(VaultError::Overflow)?;
    }
    for (trade_id, amount) in released {
        emit_cpi!(StaleReleased { vault: vault_key, event_id, trade_id, wallet, released: amount });
    }
    Ok(())
}
