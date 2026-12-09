//! A player's permissions and money.
//!
//! The wallet co-signs `authorise`, normally beside an SPL `approve` that makes the vault the delegate of its token
//! account, so later deposits need no signature from it. That signature is BSC's EIP-712 permission, and Solana's
//! signature and blockhash rules make replaying it impossible, so no nonce is kept. A smart wallet (a Squads vault)
//! signs by CPI, Solana's counterpart of ERC-1271. Withdrawals go only to a token account the wallet owns; `exit` is
//! the player's way out if the operator goes silent or leaves a trade stuck.
//!
//! The operator's silence is read from the heartbeat account, not the vault (InstantVault v1): batches take the vault
//! read-only so events run in parallel, and only `heartbeat`, `authorise`, `deposit` and the operator's `withdraw`
//! refresh it. None of these write the vault.

use anchor_lang::prelude::*;
use anchor_spl::token::{self, Mint, Token, TokenAccount, TransferChecked};

use super::{base, now, pay_out};
use crate::{constants::*, error::VaultError, events::*, state::*};

/// What the wallet lets one session key do. Amounts are token base units, as BSC's signed permission.
#[derive(AnchorSerialize, AnchorDeserialize, Clone, Debug)]
pub struct PermissionArgs {
    pub session_key: Pubkey,
    /// Most the balance plus open stakes may reach after a deposit.
    pub balance_cap: u64,
    pub per_trade_max: u64,
    pub daily_loss_limit: u64,
    /// Unix seconds, inclusive.
    pub valid_until: i64,
}

#[event_cpi]
#[derive(Accounts)]
pub struct Authorise<'info> {
    #[account(mut)]
    pub operator: Signer<'info>,
    pub wallet: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, seeds = [HEARTBEAT_SEED, vault.key().as_ref()], bump = vault.heartbeat_bump)]
    pub heartbeat: Box<Account<'info, Heartbeat>>,
    #[account(
        init_if_needed,
        payer = operator,
        space = Player::SPACE,
        seeds = [PLAYER_SEED, vault.key().as_ref(), wallet.key().as_ref()],
        bump,
    )]
    pub player: AccountLoader<'info, Player>,
    pub system_program: Program<'info, System>,
}

/// Records a permission for one session key, replacing the wallet's earlier one for the same key. The balance, open
/// trades and daily tally stay. Works while paused.
pub fn handle_authorise<'info>(ctx: Context<'info, Authorise<'info>>, p: PermissionArgs) -> Result<()> {
    let t = now()?;
    require!(p.session_key != Pubkey::default(), VaultError::ZeroKey);
    require!(p.valid_until >= t, VaultError::PermissionExpired);
    let unit = ctx.accounts.vault.unit;
    let per_trade = p.per_trade_max / unit;
    let daily = p.daily_loss_limit / unit;
    require!(daily <= i64::MAX as u64, VaultError::AmountTooLarge);

    let vault = ctx.accounts.vault.key();
    let wallet = ctx.accounts.wallet.key();
    let fresh = ctx.accounts.player.as_ref().try_borrow_data()?[..8].iter().all(|b| *b == 0);
    let mut player = if fresh { ctx.accounts.player.load_init()? } else { ctx.accounts.player.load_mut()? };
    if fresh {
        player.vault = vault;
        player.wallet = wallet;
        player.payer = ctx.accounts.operator.key();
        player.bump = ctx.bumps.player;
    }
    let slot = player
        .permissions
        .iter()
        .position(|q| q.session_key == p.session_key)
        .or_else(|| player.permissions.iter().position(|q| q.session_key == Pubkey::default() || q.valid_until < t))
        .ok_or(VaultError::TooManySessionKeys)?;
    player.permissions[slot] = Permission {
        session_key: p.session_key,
        balance_cap: p.balance_cap,
        per_trade_max_units: per_trade,
        daily_loss_units: daily,
        valid_until: p.valid_until,
    };
    drop(player);
    ctx.accounts.heartbeat.last_operator_at = t;
    emit_cpi!(Authorised {
        vault,
        wallet,
        session_key: p.session_key,
        balance_cap: p.balance_cap,
        per_trade_max_units: per_trade,
        daily_loss_units: daily,
        valid_until: p.valid_until,
    });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct Deposit<'info> {
    pub operator: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator, has_one = tokens, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, seeds = [HEARTBEAT_SEED, vault.key().as_ref()], bump = vault.heartbeat_bump)]
    pub heartbeat: Box<Account<'info, Heartbeat>>,
    #[account(mut)]
    pub player: AccountLoader<'info, Player>,
    #[account(mut, token::mint = mint)]
    pub wallet_tokens: Box<Account<'info, TokenAccount>>,
    #[account(mut)]
    pub tokens: Box<Account<'info, TokenAccount>>,
    pub mint: Box<Account<'info, Mint>>,
    pub token_program: Program<'info, Token>,
}

/// Pulls `amount` from the wallet's token account into its balance, as the delegate the wallet approved. The balance
/// plus open stakes may not pass the balance cap of a live permission for `session_key`.
pub fn handle_deposit<'info>(ctx: Context<'info, Deposit<'info>>, session_key: Pubkey, amount: u64) -> Result<()> {
    let t = now()?;
    let vault_key = ctx.accounts.vault.key();
    require!(!ctx.accounts.vault.paused, VaultError::IsPaused);
    let unit = ctx.accounts.vault.unit;
    let (wallet, balance) = {
        let mut p = ctx.accounts.player.load_mut()?;
        require_keys_eq!(p.vault, vault_key, VaultError::BadAccounts);
        require_keys_eq!(ctx.accounts.wallet_tokens.owner, p.wallet, VaultError::WrongTokenAccount);
        let cap = p.permission(&session_key, t).ok_or(VaultError::PermissionExpired)?.balance_cap;
        let held = p.balance as u128 + base(p.open_stake_units, unit)? as u128 + amount as u128;
        require!(held <= cap as u128, VaultError::OverBalanceCap);
        p.balance = p.balance.checked_add(amount).ok_or(VaultError::Overflow)?;
        (p.wallet, p.balance)
    };
    let id = ctx.accounts.vault.id.to_le_bytes();
    let seeds: &[&[u8]] = &[VAULT_SEED, &id, &[ctx.accounts.vault.bump]];
    token::transfer_checked(
        CpiContext::new_with_signer(
            ctx.accounts.token_program.key(),
            TransferChecked {
                from: ctx.accounts.wallet_tokens.to_account_info(),
                mint: ctx.accounts.mint.to_account_info(),
                to: ctx.accounts.tokens.to_account_info(),
                authority: ctx.accounts.vault.to_account_info(),
            },
            &[seeds],
        ),
        amount,
        ctx.accounts.mint.decimals,
    )?;
    ctx.accounts.heartbeat.last_operator_at = t;
    emit_cpi!(Deposited { vault: vault_key, wallet, amount, balance });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct Withdraw<'info> {
    pub authority: Signer<'info>,
    #[account(has_one = tokens, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, seeds = [HEARTBEAT_SEED, vault.key().as_ref()], bump = vault.heartbeat_bump)]
    pub heartbeat: Box<Account<'info, Heartbeat>>,
    #[account(mut)]
    pub player: AccountLoader<'info, Player>,
    #[account(mut, token::mint = mint)]
    pub wallet_tokens: Box<Account<'info, TokenAccount>>,
    #[account(mut)]
    pub tokens: Box<Account<'info, TokenAccount>>,
    pub mint: Box<Account<'info, Mint>>,
    pub token_program: Program<'info, Token>,
}

/// Pays free balance (never open stake) to a token account the wallet owns, and nowhere else. `u64::MAX` takes it
/// all. The operator or the wallet may do it, also while the vault is paused.
pub fn handle_withdraw<'info>(ctx: Context<'info, Withdraw<'info>>, amount: u64) -> Result<()> {
    let by = ctx.accounts.authority.key();
    let vault_key = ctx.accounts.vault.key();
    let is_operator = by == ctx.accounts.vault.operator;
    let (wallet, amount) = {
        let mut p = ctx.accounts.player.load_mut()?;
        require_keys_eq!(p.vault, vault_key, VaultError::BadAccounts);
        require!(is_operator || by == p.wallet, VaultError::NotAllowed);
        require_keys_eq!(ctx.accounts.wallet_tokens.owner, p.wallet, VaultError::WrongTokenAccount);
        let amount = if amount == u64::MAX { p.balance } else { amount };
        require!(amount <= p.balance, VaultError::InsufficientBalance);
        p.balance -= amount;
        (p.wallet, amount)
    };
    if is_operator {
        ctx.accounts.heartbeat.last_operator_at = now()?;
    }
    let a = &ctx.accounts;
    pay_out(&a.vault, &a.tokens, &a.mint, &a.wallet_tokens, &a.token_program, amount)?;
    emit_cpi!(Withdrawn { vault: vault_key, wallet, by, amount });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct Revoke<'info> {
    pub wallet: Signer<'info>,
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, seeds = [PLAYER_SEED, vault.key().as_ref(), wallet.key().as_ref()], bump)]
    pub player: AccountLoader<'info, Player>,
}

/// The wallet removes one of its own session keys, at once. Trades already open stand.
pub fn handle_revoke<'info>(ctx: Context<'info, Revoke<'info>>, session_key: Pubkey) -> Result<()> {
    {
        let mut p = ctx.accounts.player.load_mut()?;
        if let Some(i) = p.permissions.iter().position(|q| q.session_key == session_key && session_key != Pubkey::default()) {
            p.permissions[i] = Permission::default();
        }
    }
    emit_cpi!(Revoked { vault: ctx.accounts.vault.key(), wallet: ctx.accounts.wallet.key(), session_key });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct Exit<'info> {
    pub wallet: Signer<'info>,
    #[account(has_one = tokens, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(seeds = [HEARTBEAT_SEED, vault.key().as_ref()], bump = vault.heartbeat_bump)]
    pub heartbeat: Box<Account<'info, Heartbeat>>,
    #[account(mut, seeds = [PLAYER_SEED, vault.key().as_ref(), wallet.key().as_ref()], bump)]
    pub player: AccountLoader<'info, Player>,
    #[account(mut, token::mint = mint, token::authority = wallet)]
    pub wallet_tokens: Box<Account<'info, TokenAccount>>,
    #[account(mut)]
    pub tokens: Box<Account<'info, TokenAccount>>,
    pub mint: Box<Account<'info, Mint>>,
    pub token_program: Program<'info, Token>,
}

/// The player's way out. Opens once the operator has been silent for `silence_s` (no heartbeat or operator-signed
/// player instruction), or once the player's newest open trade has waited that long. Every open trade is handed back
/// (stake returned, fee included) and the whole balance goes to the wallet. Each handed-back trade keeps its lock in its
/// event's pool until it is released (a settle or void naming it, or `release_stale`), so exit touches no pool and
/// costs the same whatever the player holds open. Works while paused.
pub fn handle_exit<'info>(ctx: Context<'info, Exit<'info>>) -> Result<()> {
    let t = now()?;
    let vault_key = ctx.accounts.vault.key();
    let (unit, silence, last_operator_at) =
        (ctx.accounts.vault.unit, ctx.accounts.vault.silence_s as i64, ctx.accounts.heartbeat.last_operator_at);
    let (amount, refund, new_epoch) = {
        let mut p = ctx.accounts.player.load_mut()?;
        let operator_silent = t >= last_operator_at.saturating_add(silence);
        let trade_stuck = p.open_stake_units != 0 && t >= p.last_open_at.saturating_add(silence);
        require!(operator_silent || trade_stuck, VaultError::OperatorActive);
        let refund = base(p.open_stake_units, unit)?;
        let amount = p.balance.checked_add(refund).ok_or(VaultError::Overflow)?;
        require!(amount > 0, VaultError::NothingToExit);
        p.balance = 0;
        p.open_stake_units = 0;
        p.open_liability_units = 0;
        p.epoch = p.epoch.checked_add(1).ok_or(VaultError::Overflow)?;
        for s in p.slots.iter_mut().filter(|s| s.status == SLOT_OPEN) {
            s.status = SLOT_STALE;
        }
        (amount, refund, p.epoch)
    };
    let a = &ctx.accounts;
    pay_out(&a.vault, &a.tokens, &a.mint, &a.wallet_tokens, &a.token_program, amount)?;
    emit_cpi!(Exited { vault: vault_key, wallet: a.wallet.key(), amount, refunded_stake: refund, new_epoch });
    Ok(())
}

#[event_cpi]
#[derive(Accounts)]
pub struct ClosePlayer<'info> {
    pub operator: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut)]
    pub player: AccountLoader<'info, Player>,
    /// CHECK: must be the account that paid the player's rent; it gets it back.
    #[account(mut)]
    pub payer: UncheckedAccount<'info>,
}

/// Solana only: returns a player account's rent to whoever paid it, once it holds no money, no open trade, no
/// handed-back trade whose lock is still in its pool, and no order that could still fill. The wallet can be authorised
/// again later.
pub fn handle_close_player<'info>(ctx: Context<'info, ClosePlayer<'info>>) -> Result<()> {
    let t = now()?;
    let wallet = {
        let p = ctx.accounts.player.load()?;
        require_keys_eq!(p.vault, ctx.accounts.vault.key(), VaultError::BadAccounts);
        require_keys_eq!(p.payer, ctx.accounts.payer.key(), VaultError::BadAccounts);
        require!(p.is_empty(t), VaultError::PlayerNotEmpty);
        p.wallet
    };
    ctx.accounts.player.close(ctx.accounts.payer.to_account_info())?;
    emit_cpi!(PlayerClosed { vault: ctx.accounts.vault.key(), wallet });
    Ok(())
}

#[derive(Accounts)]
pub struct Beat<'info> {
    pub operator: Signer<'info>,
    #[account(has_one = operator @ VaultError::NotOperator)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, seeds = [HEARTBEAT_SEED, vault.key().as_ref()], bump = vault.heartbeat_bump)]
    pub heartbeat: Box<Account<'info, Heartbeat>>,
}

/// The operator says it is alive, for `exit`'s silence clock. Batches do not refresh it (they take the vault
/// read-only), so the operator sends this on its own schedule, about every minute. It writes only the heartbeat
/// account, so it never waits on a batch or holds one up.
pub fn handle_heartbeat<'info>(ctx: Context<'info, Beat<'info>>) -> Result<()> {
    ctx.accounts.heartbeat.last_operator_at = now()?;
    Ok(())
}
