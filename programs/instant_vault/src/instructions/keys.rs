//! Replacing the operator, oracle, guardian and allocator keys, each only `key_change_delay_s` after the admin proposes
//! it, so anyone watching the vault sees a change coming (BSC audit finding A-06). The operator, the oracle and the
//! allocator must always be three different keys. Rotation does not reset the exit clock: only the operator's own
//! actions do.

use anchor_lang::prelude::*;

use super::{now, AdminOnly};
use crate::{constants::*, error::VaultError, events::*, state::PendingKey};

fn check_role(role: u8) -> Result<usize> {
    require!(role <= ROLE_ALLOCATOR, VaultError::BadConfig);
    Ok(role as usize)
}

/// The operator, the oracle and the allocator are always three different keys; the guardian may be any.
fn check_roles_differ(v: &crate::state::Vault, role: u8, key: &Pubkey) -> Result<()> {
    if role == ROLE_GUARDIAN {
        return Ok(());
    }
    let clash = (role != ROLE_OPERATOR && *key == v.operator)
        || (role != ROLE_ORACLE && *key == v.oracle)
        || (role != ROLE_ALLOCATOR && *key == v.allocator);
    require!(!clash, VaultError::RolesMustDiffer);
    Ok(())
}

/// Proposes a new key for one role. A new proposal for the role replaces the old one and restarts the delay.
pub fn handle_propose_key<'info>(ctx: Context<'info, AdminOnly<'info>>, role: u8, key: Pubkey) -> Result<()> {
    let r = check_role(role)?;
    require!(key != Pubkey::default(), VaultError::ZeroKey);
    let v = &mut ctx.accounts.vault;
    check_roles_differ(v, role, &key)?;
    let eta = now()?.checked_add(v.key_change_delay_s as i64).ok_or(VaultError::Overflow)?;
    v.pending_keys[r] = PendingKey { key, eta };
    let current = v.key_of(role);
    emit_cpi!(KeyChangeProposed { vault: ctx.accounts.vault.key(), role, current, proposed: key, eta });
    Ok(())
}

/// Withdraws a proposed key change before it takes effect.
pub fn handle_cancel_key<'info>(ctx: Context<'info, AdminOnly<'info>>, role: u8) -> Result<()> {
    let r = check_role(role)?;
    let v = &mut ctx.accounts.vault;
    let proposed = v.pending_keys[r].key;
    require!(proposed != Pubkey::default(), VaultError::NoPendingKey);
    v.pending_keys[r] = PendingKey::default();
    emit_cpi!(KeyChangeCancelled { vault: ctx.accounts.vault.key(), role, proposed });
    Ok(())
}

/// Puts a proposed key in place once its delay has passed. Trades already open are unaffected; from now on only the
/// new key acts for the role (for the oracle: only its readings are accepted).
pub fn handle_execute_key<'info>(ctx: Context<'info, AdminOnly<'info>>, role: u8) -> Result<()> {
    let r = check_role(role)?;
    let t = now()?;
    let v = &mut ctx.accounts.vault;
    let p = v.pending_keys[r];
    require!(p.key != Pubkey::default(), VaultError::NoPendingKey);
    require!(t >= p.eta, VaultError::KeyChangeNotReady);
    check_roles_differ(v, role, &p.key)?;
    v.pending_keys[r] = PendingKey::default();
    let previous = v.key_of(role);
    match role {
        ROLE_OPERATOR => v.operator = p.key,
        ROLE_ORACLE => v.oracle = p.key,
        ROLE_GUARDIAN => v.guardian = p.key,
        _ => v.allocator = p.key,
    }
    emit_cpi!(KeyChanged { vault: ctx.accounts.vault.key(), role, previous, current: p.key });
    Ok(())
}
