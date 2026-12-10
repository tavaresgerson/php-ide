# Security policy

## Supported versions

Security fixes go into the latest release and the nightly build. Older
releases are not patched: update to the latest one.

## Reporting a vulnerability

Please report security problems **privately**, not in a public issue: use
[Report a vulnerability](https://github.com/tavaresgerson/php-ide/security/advisories/new)
in the repository's Security tab. Include what an attacker can do, the steps
to reproduce and the PHP IDE version (`phpide --version`).

You will get an answer within 7 days. Once a fix is released, the advisory
is published with credit to you, unless you prefer otherwise.

## What PHP IDE runs on its own

Opening a project is trusting it, as in most IDEs. To give you completion,
diagnostics and formatting, PHP IDE runs tools from the project itself —
the linters and formatters installed in its `node_modules` (ESLint, Biome,
Oxlint, Oxfmt, dprint, Prettier) and the project's TypeScript — and the
PHP, Composer and Git on your system. Open projects you do not trust in a
container or a separate user account.

Things PHP IDE does not do: it sends nothing anywhere on its own (no
telemetry; logs and crash reports stay in `~/.local/state/phpide/`), and
it never writes database passwords to files that go into Git (they are
kept in `.phpide/datasources.local.json`, readable only by you).
