# Pull request

## What changed

<!-- A short imperative description. -->

## Verification

<!-- Commands run, and their real result. Do not paste a plan. -->

- [ ] `cargo test --workspace`
- [ ] `cargo test --manifest-path apps/desktop-native/Cargo.toml`
- [ ] Browser/messaging suites if UI or channels changed
- [ ] `./scripts/smoke-release.sh` if packaging changed

## Limits

<!-- What remains unverified? Real providers, devices, macOS/iOS, public TLS? -->

## Checklist

- [ ] No credentials, device tokens or pairing codes are included
- [ ] Documentation updated if behavior or limits changed
- [ ] The PR states what was demonstrated, not only what was intended
