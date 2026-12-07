# crisp-instant-solana-programs

The Solana programs behind CRISP's Instant Markets, published so anyone can rebuild them and check them against the
bytes deployed on chain.

| Program | What it does | Devnet address |
|---|---|---|
| `instant_vault` | Holds each player's balance, the house pool and fees in USDC; fills orders signed for players and settles trades on oracle readings | `3k7WAiW3KGMyumGxHYYMEmgF86wwekDs3jeUMeFJZ6pQ` |
| `updown_module` | The Up/Down market rules the vault asks; immutable | `EiVaS3J1Jk7xud6yZBxvAYdvFB9dtA85zjCosTfK8soM` |
| `toy_module` | A test-only module, never deployed | – |

## Rebuild and compare

The build runs in Solana's verifiable-build image, pinned in `Cargo.toml` (`[workspace.metadata.cli]`), so the same
commit always produces the same bytes.

```bash
cargo install solana-verify --locked
solana-verify build --library-name instant_vault --base-image solanafoundation/solana-verifiable-build:4.4.2
solana-verify get-executable-hash target/deploy/instant_vault.so
solana-verify get-program-hash -u devnet 3k7WAiW3KGMyumGxHYYMEmgF86wwekDs3jeUMeFJZ6pQ
```

Do the same with `--library-name updown_module` and its address. On an Arm machine, set
`DOCKER_DEFAULT_PLATFORM=linux/amd64` first: the image is x86 only.

This repository mirrors the programs of a private repository, where their tests and tooling live.
