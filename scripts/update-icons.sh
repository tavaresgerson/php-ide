#!/usr/bin/env bash
# Regenerates crates/phpide-icons/assets/*.svg from the Tabler Icons npm
# package: every icon listed in crates/phpide-icons/assets/manifest.json is
# copied from the outline set of one Tabler version, so running it again
# with the same version changes nothing. To bring in a new icon, add an
# entry to the manifest (and the variant in src/lib.rs) and run the script.
#
# Usage: scripts/update-icons.sh [--check] [version]
#   version   Tabler version to copy from (default: the manifest's).
#   --check   writes nothing: lists the files that differ from that
#             version and fails if any does (CI runs it).
#
# A name missing from the version stops the script before any file is
# written, with the list of the missing names.
set -euo pipefail
cd "$(dirname "$0")/.."
ASSETS=crates/phpide-icons/assets

CHECK=0
if [[ "${1:-}" == "--check" ]]; then
  CHECK=1
  shift
fi
VERSION=${1:-$(node -p "require('./$ASSETS/manifest.json').version")}

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
(cd "$TMP" && npm pack --silent "@tabler/icons@$VERSION" >/dev/null && tar xzf tabler-icons-*.tgz)

node - "$TMP/package" "$ASSETS" "$VERSION" "$CHECK" <<'JS'
const fs = require('fs');
const [pkg, assets, version, check] = process.argv.slice(2);
const dir = `${pkg}/icons/outline`;
const manifestPath = `${assets}/manifest.json`;
const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));

const missing = manifest.icons
  .map((icon) => icon.tabler)
  .filter((name) => !fs.existsSync(`${dir}/${name}.svg`));
if (missing.length > 0) {
  console.error(`missing in Tabler ${version}: ${missing.join(', ')}`);
  process.exit(1);
}

// The manifest after the update: same entries, this version.
const copyright = (fs.readFileSync(`${pkg}/LICENSE`, 'utf8').match(/^Copyright .*$/m) || [])[0];
const updated = {
  ...manifest,
  version,
  ...(copyright ? { copyright } : {}),
  note: `Outline icons from Tabler Icons ${version}, stored under semantic file names. Regenerate with scripts/update-icons.sh.`,
};
const manifestText = JSON.stringify(updated, null, 2) + '\n';

const changed = [];
for (const icon of manifest.icons) {
  const target = `${assets}/${icon.name}.svg`;
  const source = fs.readFileSync(`${dir}/${icon.tabler}.svg`, 'utf8');
  const current = fs.existsSync(target) ? fs.readFileSync(target, 'utf8') : null;
  if (current !== source) {
    changed.push(`${icon.name}.svg (${icon.tabler})`);
    if (check !== '1') fs.writeFileSync(target, source);
  }
}
if (fs.readFileSync(manifestPath, 'utf8') !== manifestText) {
  changed.push('manifest.json');
  if (check !== '1') fs.writeFileSync(manifestPath, manifestText);
}

if (check === '1') {
  if (changed.length > 0) {
    console.error(`differ from Tabler ${version}:\n  ${changed.join('\n  ')}`);
    console.error('run scripts/update-icons.sh to regenerate them');
    process.exit(1);
  }
  console.log(`${manifest.icons.length} icons match Tabler ${version}`);
} else {
  console.log(`${manifest.icons.length} icons from Tabler ${version}; ${changed.length} file(s) changed`);
}
JS

if [[ $CHECK == 0 ]]; then
  cargo test -q -p phpide-icons
fi
