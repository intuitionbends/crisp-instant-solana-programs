use anchor_lang::prelude::*;

/// Errors that fail a whole instruction. A refused order inside `open_trades` is not one of these: it is reported in
/// the batch's event and the batch goes on, as on BSC.
#[error_code]
pub enum VaultError {
    #[msg("Only the operator may do this")]
    NotOperator,
    #[msg("Only the admin may do this")]
    NotAdmin,
    #[msg("Only the guardian may do this")]
    NotGuardian,
    #[msg("Only the proposed admin may accept the role")]
    NotPendingAdmin,
    #[msg("Only the operator or the player may do this")]
    NotAllowed,
    #[msg("Only the program's upgrade authority may create a vault")]
    NotUpgradeAuthority,
    #[msg("The vault is paused")]
    IsPaused,
    #[msg("A key may not be zero")]
    ZeroKey,
    #[msg("A setting is out of range")]
    BadConfig,
    #[msg("The permission has expired or was revoked")]
    PermissionExpired,
    #[msg("An amount is too large to store")]
    AmountTooLarge,
    #[msg("The wallet already has as many session keys as it may")]
    TooManySessionKeys,
    #[msg("This would take the balance and open stakes past the balance cap")]
    OverBalanceCap,
    #[msg("Not enough balance")]
    InsufficientBalance,
    #[msg("Not enough money in the treasury")]
    InsufficientHouse,
    #[msg("The fee rate is above the vault's limit")]
    FeeAboveLimit,
    #[msg("The operator is active and no trade is stuck")]
    OperatorActive,
    #[msg("Nothing to exit with")]
    NothingToExit,
    #[msg("The player still holds money, an open trade or an order that could still fill")]
    PlayerNotEmpty,
    #[msg("The token account is not the right one")]
    WrongTokenAccount,
    #[msg("The accounts after the named ones do not match the items")]
    BadAccounts,
    #[msg("The signed readings in this transaction are malformed, not the oracle's or not for this vault")]
    BadReadings,
    #[msg("A trade could not be settled: see the log for its index, why and code")]
    SettleRefused,
    #[msg("A trade could not be voided: see the log for its index and why")]
    VoidRefused,
    #[msg("An amount overflowed")]
    Overflow,
    #[msg("The operator and the oracle must be different keys")]
    RolesMustDiffer,
    #[msg("No key change is proposed for this role")]
    NoPendingKey,
    #[msg("The key change's delay has not passed")]
    KeyChangeNotReady,
    #[msg("Not a program that can never change: a module must be deployed with no upgrade authority")]
    BadModule,
    #[msg("That module id is taken")]
    ModuleExists,
    #[msg("No module with that id")]
    UnknownModuleId,
    #[msg("No module is proposed under that id")]
    NoPendingModule,
    #[msg("The module's delay has not passed")]
    ModuleNotReady,
    #[msg("The module is not open")]
    ModuleNotOpen,
    #[msg("The module is not closed")]
    ModuleNotClosed,
    #[msg("Only the allocator may do this")]
    NotAllocator,
    #[msg("An event id may not be 0")]
    BadEventId,
    #[msg("The pool still has an open trade or locked money")]
    PoolBusy,
    #[msg("Pool moves must be whole units")]
    NotWholeUnits,
    #[msg("Not enough free money in the pool")]
    InsufficientPool,
    #[msg("A trade named for release is open, not handed back by an exit")]
    NotStale,
    #[msg("A settle or void item is not of the batch's event")]
    WrongEvent,
}
