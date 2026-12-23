# AGENTS.md — SigmaOS-ln

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code (`#![forbid(unsafe_code)]`).
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; feature branches only for work needing tests.
- Tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.
- Fidelity target: byte-identical observable behaviour vs the reference
  tool where applicable.

## Component notes

- ln(1)-compatible filesystem link creator
- Faithful port of GNU coreutils ln.c + backupfile.c/backup-find.c +
  file-set.c + same.c + force-link.c + relpath.c semantics:
  getopt_long "bdfinrst:vFLPS:T" emulation (permute, unique-prefix,
  POSIXLY_CORRECT), --backup optional arg + VERSION_CONTROL/SIMPLE_BACKUP_SUFFIX
  env, numbered backup scan (.~N~ carry), -i yesno stdin prompt, -L/-P/-r
  canonicalization, same-nameat detection, dest-set clobber protection
  (link(1) data-loss guard), force_linkat/force_symlinkat CuXXXXXX temp+renameat,
  verbatim argv[0], GNU-exact help/version + translation-note splice.
- Differential contract: stdout/stderr/exit + resulting link types,
  backup names, and inode identity byte-identical to GNU ln 9.4.

## Repository Skill

- Read `.agents/skills/sigmaos-ln-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
