#!/usr/bin/env bash
# Builds the TEST oceania-feeder (amd64, arm64) inside its build image: the same source as
# feeder, except that it also trusts /usr/local/share/oceania-feeder-test/ca.pem when
# that file exists (the release build has no way to add a CA). Never ship this build.
# Usage (in the image): build-test-feeder.sh <feeder source> <out dir>
set -euo pipefail
src=$1 out=$2
work=/work/feeder
mkdir -p "$work" "$out"
# The source without its target directory; the cargo caches live in /work (a volume).
tar -C "$src" --exclude=./target -cf - . | tar -C "$work" -xf -
main="$work/src/main.rs"
grep -q 'Tls::webpki()' "$main" || { echo "main.rs no longer calls Tls::webpki(); update this script" >&2; exit 1; }
sed -i 's/Tls::webpki()/test_tls()/g' "$main"
cat >>"$main" <<'EOF'

/// TEST BUILD ONLY (linux/tests/build-test-feeder.sh): also trusts the test CA.
fn test_tls() -> Tls {
    match std::fs::read("/usr/local/share/oceania-feeder-test/ca.pem") {
        Ok(pem) => Tls::with_extra_roots(&pem).expect("the test CA parses"),
        Err(_) => Tls::webpki(),
    }
}
EOF
cd "$work"
export CARGO_HOME=/work/cargo-home CARGO_TARGET_DIR=/work/target
for pair in x86_64-unknown-linux-musl:amd64 aarch64-unknown-linux-musl:arm64; do
  t=${pair%%:*} a=${pair##*:}
  cargo zigbuild --release --locked --target "$t" 2>&1 | grep -Ev '^\s+(Compiling|Downloaded|Downloading)' | tail -n 3
  cp "$CARGO_TARGET_DIR/$t/release/oceania-feeder" "$out/oceania-feeder-linux-$a"
done
ls -l "$out"
