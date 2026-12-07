# Tanuki — working agreement

## Collaboration

The user wants to be closely involved in the code design, especially the
abstractions. They design applications by working out individual pieces and
then stringing them together; follow the same approach.

- Before implementing a piece (a type, trait, module boundary, protocol
  message set, state owner, ...), present it to the user and get it agreed.
- Explain with (pseudo)code samples rather than prose: the types, the local
  API, a short usage example, and how data flows to the neighbouring pieces.
- Give alternative options where they genuinely exist, with their tradeoffs
  and a recommendation. Don't invent strawmen to fill a list.
- Keep pieces small enough to discuss in one go. Don't present a whole
  architecture at once.
- Once a piece is agreed, implementing it (including private helpers) does not
  need further approval. Deviating from its agreed shape does: bring it back
  rather than working around it.
- Prefer spending time to keep the system structurally simple and elegant over
  quick progress. If something becomes awkward, revisit the design with the
  user instead of adding a workaround.
- Keep the first version small. Don't add machinery for hypothetical edge
  cases. Log unusual behaviour liberally.

## Documents

- `docs/spec.md` — the agreed model and decisions. Proposals and open
  questions are marked as such; don't silently promote them to decisions.
  Update it when a decision is made.
- `docs/toolchain.md` (once there is code) — pinned nightly, enabled unstable
  features, why, and links.
- Earlier incarnations live on other branches: `mqtt-like` (topic tree; its
  `docs/user-stories/` hold many concrete use cases) and `code-first`. Use them
  as reference for use cases and lessons, not as requirements.

## Rust

- Rust nightly, pinned to a dated nightly in `rust-toolchain.toml` with rustfmt
  and Clippy. Commit `Cargo.lock`. Upgrade deliberately.
- Unstable features are welcome when they make code clearer (e.g.
  `never_type`); not for novelty. Confirm them with a compile check against the
  pinned compiler and record them in `docs/toolchain.md`.
- Check std, Unstable Book and crate docs before writing a workaround, a long
  combinator chain, or adding a compatibility crate.
- Prefer native async traits over `async-trait`.
- Expected starting crates: Tokio, Serde, thiserror, tracing, Axum, Jiff and a
  JSON and MessagePack library. Don't add a crate for what std expresses
  clearly; don't reimplement a substantial facility to avoid a dependency.

## Domain modelling and errors

- Distinct types for distinct concepts (entity IDs, interface names, client
  names, ...). Semantic enums over booleans. Make invalid states
  unrepresentable where practical; otherwise guard them at the owning type's
  API. Keep invariant-bearing fields private; deserialize external DTOs and
  convert through validating constructors.
- Custom error enums via thiserror; no anyhow. Keep sources and meaningful
  variants; don't flatten errors into strings.
- Debug assertions are for cheap, side-effect-free double checks only. Bad user
  input gets a typed error, never a panic.

## Testing and checks

- Behaviour-first TDD: write a test that fails for the intended missing
  behaviour, implement, refactor. Unit, integration and end-to-end tests;
  end-to-end tests run the real server and transport with simulated clients.
- Run rustfmt, Clippy (`-D warnings`) and the relevant tests for each task. Don't
  silence broad lint classes; targeted allowances need a short reason.

## Completion

Report what was delivered, tests run and their results, provisional defaults,
and remaining limitations. Commit and push completed work after running the
checks, including code, tests and docs. The repository has no secrets and the
user grants standing authorization to push to `github:darkwater/tanuki` (the
`github` remote); don't ask for push confirmation. Report it if committing or
pushing is blocked.
