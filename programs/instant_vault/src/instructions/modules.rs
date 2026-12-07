//! The module registry, as on BSC: the admin proposes a program under an unused id, adds it once
//! `key_change_delay_s` has passed, or cancels; the admin or the guardian closes a module at once (its open trades
//! still settle, void and exit); the admin reopens it at once. A module is never replaced, and an id is never reused.

use anchor_lang::prelude::*;

use super::now;
use crate::{constants::*, error::VaultError, events::*, registry::immutable_program_slot, state::*};

#[event_cpi]
#[derive(Accounts)]
#[instruction(id: u32)]
pub struct ProposeModule<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(has_one = admin @ VaultError::NotAdmin)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(
        init_if_needed,
        payer = admin,
        space = 8 + ModuleEntry::INIT_SPACE,
        seeds = [MODULE_SEED, vault.key().as_ref(), &id.to_le_bytes()],
        bump,
    )]
    pub entry: Box<Account<'info, ModuleEntry>>,
    /// CHECK: checked to be a program that can never change.
    pub module_program: UncheckedAccount<'info>,
    /// CHECK: the program's ProgramData, checked with it.
    pub module_program_data: UncheckedAccount<'info>,
    pub system_program: Program<'info, System>,
}

/// Proposes a new module under an id never added. It can be added `key_change_delay_s` from now, so anyone watching
/// the vault sees it coming. A new proposal under a pending id replaces it and restarts the delay, as on BSC.
pub fn handle_propose_module<'info>(ctx: Context<'info, ProposeModule<'info>>, id: u32) -> Result<()> {
    require!(id != 0 && ctx.accounts.entry.status != MODULE_ADDED, VaultError::ModuleExists);
    let program_slot = immutable_program_slot(&ctx.accounts.module_program, &ctx.accounts.module_program_data)?;
    let eta = now()?.checked_add(ctx.accounts.vault.key_change_delay_s as i64).ok_or(VaultError::Overflow)?;
    let vault = ctx.accounts.vault.key();
    let program = ctx.accounts.module_program.key();
    let e = &mut ctx.accounts.entry;
    e.vault = vault;
    e.id = id;
    e.program = program;
    e.status = MODULE_PROPOSED;
    e.open = false;
    e.eta = eta;
    e.program_slot = program_slot;
    e.bump = ctx.bumps.entry;
    emit_cpi!(ModuleProposed { vault, id, program, program_slot, eta });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct CancelModule<'info> {
    #[account(mut)]
    pub admin: Signer<'info>,
    #[account(has_one = admin @ VaultError::NotAdmin)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(
        mut,
        close = admin,
        has_one = vault @ VaultError::BadAccounts,
        constraint = entry.status == MODULE_PROPOSED @ VaultError::NoPendingModule,
    )]
    pub entry: Box<Account<'info, ModuleEntry>>,
}

/// Withdraws a proposal before it is added. Its id can be proposed again.
pub fn handle_cancel_module<'info>(ctx: Context<'info, CancelModule<'info>>) -> Result<()> {
    emit_cpi!(ModuleProposalCancelled { vault: ctx.accounts.vault.key(), id: ctx.accounts.entry.id });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct AddModule<'info> {
    pub admin: Signer<'info>,
    #[account(has_one = admin @ VaultError::NotAdmin)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, has_one = vault @ VaultError::BadAccounts, constraint = entry.program == module_program.key() @ VaultError::BadModule)]
    pub entry: Box<Account<'info, ModuleEntry>>,
    /// CHECK: the program proposed, checked again to be one that can never change.
    pub module_program: UncheckedAccount<'info>,
    /// CHECK: the program's ProgramData, checked with it.
    pub module_program_data: UncheckedAccount<'info>,
}

/// Adds a proposed module once its delay has passed, if its program still can never change.
pub fn handle_add_module<'info>(ctx: Context<'info, AddModule<'info>>) -> Result<()> {
    let e = &ctx.accounts.entry;
    require!(e.status == MODULE_PROPOSED, VaultError::NoPendingModule);
    require!(now()? >= e.eta, VaultError::ModuleNotReady);
    let program_slot = immutable_program_slot(&ctx.accounts.module_program, &ctx.accounts.module_program_data)?;
    require!(program_slot == e.program_slot, VaultError::BadModule);
    let e = &mut ctx.accounts.entry;
    e.status = MODULE_ADDED;
    e.open = true;
    emit_cpi!(ModuleAdded { vault: ctx.accounts.vault.key(), id: e.id, program: e.program, program_slot });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct CloseModule<'info> {
    pub authority: Signer<'info>,
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, has_one = vault @ VaultError::BadAccounts)]
    pub entry: Box<Account<'info, ModuleEntry>>,
}

/// Stops a module opening new trades, at once. Admin or guardian.
pub fn handle_close_module<'info>(ctx: Context<'info, CloseModule<'info>>) -> Result<()> {
    let by = ctx.accounts.authority.key();
    let v = &ctx.accounts.vault;
    require!(by == v.admin || by == v.guardian, VaultError::NotAllowed);
    let e = &mut ctx.accounts.entry;
    require!(e.status == MODULE_ADDED, VaultError::UnknownModuleId);
    require!(e.open, VaultError::ModuleNotOpen);
    e.open = false;
    emit_cpi!(ModuleClosed { vault: ctx.accounts.vault.key(), id: e.id, by });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct ReopenModule<'info> {
    pub admin: Signer<'info>,
    #[account(has_one = admin @ VaultError::NotAdmin)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, has_one = vault @ VaultError::BadAccounts, constraint = entry.program == module_program.key() @ VaultError::BadModule)]
    pub entry: Box<Account<'info, ModuleEntry>>,
    /// CHECK: the module's program, checked again.
    pub module_program: UncheckedAccount<'info>,
    /// CHECK: the program's ProgramData, checked with it.
    pub module_program_data: UncheckedAccount<'info>,
}

/// Lets a closed module open new trades again, at once, like `unpause`: its program is the one announced and added,
/// so reopening brings in nothing new. A guardian's close is undone by the admin without waiting.
pub fn handle_reopen_module<'info>(ctx: Context<'info, ReopenModule<'info>>) -> Result<()> {
    let e = &ctx.accounts.entry;
    require!(e.status == MODULE_ADDED, VaultError::UnknownModuleId);
    require!(!e.open, VaultError::ModuleNotClosed);
    let program_slot = immutable_program_slot(&ctx.accounts.module_program, &ctx.accounts.module_program_data)?;
    require!(program_slot == e.program_slot, VaultError::BadModule);
    let e = &mut ctx.accounts.entry;
    e.open = true;
    emit_cpi!(ModuleReopened { vault: ctx.accounts.vault.key(), id: e.id });
    Ok(())
}
