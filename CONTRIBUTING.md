# Contributing

## Setup

- Rust stable with `rustfmt` and `clippy`.
- Node.js 22 with npm, then `npm ci --prefix third_party` for intelephense
  and the frontend gates' servers: typescript-language-server with
  TypeScript 5.9, TypeScript 7 (as `typescript7`), the vscode HTML/CSS/ESLint
  servers, ESLint and Biome (`node_modules` is local and not versioned).
- PHP CLI, Xdebug and PHPUnit for the run/debug/test gates. On
  Debian/Ubuntu: `sudo apt-get install -y php-cli php-xdebug phpunit`.
- `Cargo.lock` is versioned; `cargo build --locked` reproduces the same
  dependency versions.

## Quality gates

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --features phpide-ui/experimental -- -D warnings
cargo test --workspace
cargo test -p phpide-ui --features experimental
python3 scripts/unwrap-ratchet.py --check
python3 scripts/code_limits.py --check
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

The two ratchets keep what [docs/CODE-GUIDE.md](docs/CODE-GUIDE.md) asks
for — no new `.unwrap()` outside the tests, and no file, function or
missing doc over the limits — from getting worse; after an improvement,
`--update` lowers the baseline in the same change.

Tests run in parallel. The DBGp tests bind free ports and the UI tests keep
their state (recovery, crash reports, keymap) per process or per thread.
A test skipped because a tool is missing counts as **not verified**, never
as supported. CI (`.github/workflows/ci.yml`) runs the same commands with
PHP, Xdebug, Composer and intelephense installed.

Visual snapshots live in `crates/phpide-ui/tests/snapshots/`; a mismatch
writes the new image to `target/snapshots/` (set `UPDATE_SNAPSHOTS=1` when
the change is intended). Review screenshots of each phase, in the three
themes: `cargo test -p phpide-ui phase8_screenshots -- --ignored`.

The README screenshots (`docs/screenshots/`) are rendered from a demo
project by `cargo test -p phpide-ui readme_screenshots -- --ignored`. It
needs PHP, Git and PHPantom; the database screenshot also needs the servers
of `scripts/db-test-servers.sh` and is skipped without them.

`scripts/baseline.sh` runs all of the above plus the release build and the
benchmarks, keeps going when a step fails, and writes
`target/baseline/<timestamp>/summary.md`. Use `--quick` to skip the build and
benchmarks.

## Packages

```bash
bash scripts/package-deb.sh                        # target/package/phpide_<version>_<arch>.deb
APPIMAGETOOL=/path/to/appimagetool bash scripts/package-appimage.sh
flatpak-builder --user --install-deps-from=flathub --install --force-clean \
  target/flatpak/build packaging/flatpak/io.github.tavaresgerson.PhpIde.yml
```

All three install the same files through `scripts/install-files.sh`. The
version is `PHPIDE_VERSION` when set (also compiled into the binary, for
`--version` and About), otherwise the one in `crates/phpide-ui/Cargo.toml`.

## Releases

The CI publishes them (`.github/workflows/ci.yml`); the version always
comes from the tags (`scripts/release-version.sh`):

- **Pushing a `v*` tag** (annotated: its message is the release text)
  builds the .deb, the AppImage and the Flatpak with that version
  (`v1.2.3` → `1.2.3`) and publishes the release with them and a
  `SHA256SUMS`. A tag with a hyphen (`v1.0.0-rc.1`) makes a pre-release.
  Tag a commit of `master` whose CI is green: `git tag -a v1.2.3` and
  `git push origin v1.2.3`.
- **Every push to `master`** that passes the CI replaces the `nightly`
  pre-release, with fixed file names and the version
  `<last tag>+git<commits>.g<hash>`.

## Rules

1. Nothing blocks the UI thread: Git, filesystem, processes and network go
   through background jobs.
2. A phase or task is done only with evidence: an interaction test, a
   screenshot for visual changes and a measurement for performance claims.
3. Small commits. Extract code from `main.rs` without behavior changes
   first, then change the behavior or the visuals.
4. Frozen features (now only the Welcome screen's Plugins and Learn tabs)
   stay behind `crate::scope::EXPERIMENTAL`; do not expose them in the
   default build.
5. No placeholder presented as a working feature: hide it until it works.
6. UI text is in English.
7. New code follows [docs/CODE-GUIDE.md](docs/CODE-GUIDE.md):
   Model–View–Update in the interface, the size limits, comments in
   English and one folder per area.

## Database tests against real servers

`phpide-db`, the Database tool window and the SQL consoles have tests
against real servers. With Docker, `scripts/db-test-servers.sh` starts
PostgreSQL 17 (plain and with TLS), MySQL 8.4 and MariaDB 11.4 and prints
the variables the tests read:

```bash
eval "$(scripts/db-test-servers.sh up)"
cargo test -p phpide-db
cargo test -p phpide-ui -- database gate_sql_console
scripts/db-test-servers.sh down
```

A test whose server is missing prints `BLOCKED` and passes; the CI
`database` job fails on any `BLOCKED`. `PHPIDE_TEST_SSH=1` runs the SSH
tunnel tests through an `sshd` the test starts itself.

Without Docker or root, the packages can be extracted under `target/tmp/db`
(nothing is installed system-wide):

```bash
mkdir -p target/tmp/db/postgres-pkg && cd target/tmp/db/postgres-pkg
apt-get download postgresql-16
dpkg-deb -x postgresql-16_*.deb root
mkdir -p ../postgres-data ../postgres-socket
root/usr/lib/postgresql/16/bin/initdb -D ../postgres-data --no-locale --auth=trust --username=gate
root/usr/lib/postgresql/16/bin/postgres -D ../postgres-data -p 55432 -k "$PWD/../postgres-socket"
```

```bash
mkdir -p target/tmp/db/mariadb-pkg && cd target/tmp/db/mariadb-pkg
apt-get download mariadb-server mariadb-server-core mariadb-client-core
for package in *.deb; do dpkg-deb -x "$package" root; done
root/usr/bin/mariadb-install-db --basedir="$PWD/root/usr" --datadir="$PWD/../mariadb-data" --auth-root-authentication-method=normal --skip-test-db
root/usr/sbin/mariadbd --no-defaults --basedir="$PWD/root/usr" --datadir="$PWD/../mariadb-data" --socket="$PWD/../mariadb.sock" --port=33306 --bind-address=127.0.0.1
```

```bash
export PHPIDE_TEST_POSTGRES_URL='postgresql://gate@127.0.0.1:55432/postgres'
export PHPIDE_TEST_MARIADB_URL='mysql://root@127.0.0.1:33306/mysql'
cargo test -p phpide-db
```
