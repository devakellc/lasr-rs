#!/usr/bin/env bash
# P0-6: the cost of `ureq` with its `rustls` feature, measured on three
# minimal binaries made under spikes/target/p06-depcost:
#
#   base       no dependency: prints the length of its argument;
#   ureq       GETs a URL with ureq 3.6.0, features ["rustls"], default
#              features off (no gzip, IO-15): rustls with aws-lc-rs;
#   ureq-ring  the same with ureq's "rustls-no-provider" and
#              "rustls-webpki-roots", and rustls with ring, installed as
#              the process default provider: for comparison.
#
#   spikes/depcost.sh [ROUNDS] [URL]
#
# Prints, per variant: the crates of `cargo tree` (normal and build
# dependencies, for Linux x86-64 and for every target), the license of every
# package (`cargo metadata`), the clean release build time of ROUNDS rounds
# (default 3) interleaved over the variants, the size of the binary, plain
# and stripped, and one run of it. Then what aws-lc-sys built with.
set -euo pipefail
ROUNDS=${1:-3}
URL=${2:-https://s3-us-west-2.amazonaws.com/usgs-lidar-public/AZ_BrawleyRillito_TL_2018/ept.json}
cd "$(dirname "$0")"
DIR=$PWD/target/p06-depcost
VARIANTS="base ureq ureq-ring"

make_variant() {
    local v=$1 d=$DIR/$1
    mkdir -p "$d/src"
    {
        echo '[package]'
        echo "name = \"depcost-$v\""
        echo 'version = "0.0.0"'
        echo 'edition = "2024"'
        echo 'publish = false'
        echo
        echo '[workspace]'
        echo
        echo '[dependencies]'
        case $v in
        ureq)
            echo 'ureq = { version = "=3.6.0", default-features = false, features = ["rustls"] }'
            ;;
        ureq-ring)
            echo 'ureq = { version = "=3.6.0", default-features = false, features = ["rustls-no-provider", "rustls-webpki-roots"] }'
            echo 'rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }'
            ;;
        esac
    } > "$d/Cargo.toml"
    case $v in
    base)
        cat > "$d/src/main.rs" <<'EOF'
fn main() {
    let url = std::env::args().nth(1).unwrap_or_default();
    println!("{}", url.len());
}
EOF
        ;;
    ureq)
        cat > "$d/src/main.rs" <<'EOF'
fn main() {
    let url = std::env::args().nth(1).expect("URL");
    let mut r = ureq::get(&url).call().expect("request failed");
    let body = r.body_mut().read_to_vec().expect("body");
    println!("{} {}", r.status(), body.len());
}
EOF
        ;;
    ureq-ring)
        cat > "$d/src/main.rs" <<'EOF'
fn main() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("provider");
    let url = std::env::args().nth(1).expect("URL");
    let mut r = ureq::get(&url).call().expect("request failed");
    let body = r.body_mut().read_to_vec().expect("body");
    println!("{} {}", r.status(), body.len());
}
EOF
        ;;
    esac
}

echo "== depcost at $(date -Is)"
echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
echo "RUST $(rustc -V) $(cargo -V)"
echo "TOOLS gcc=$(gcc -dumpfullversion 2>/dev/null || echo none)" \
    "cc=$(command -v cc || echo none) cmake=$(command -v cmake || echo none)" \
    "nasm=$(command -v nasm || echo none) clang=$(command -v clang || echo none)" \
    "go=$(command -v go || echo none) perl=$(command -v perl || echo none)"
echo "   $(uptime)"
for v in $VARIANTS; do
    make_variant "$v"
    (cd "$DIR/$v" && cargo generate-lockfile -q && cargo fetch -q)
    n_linux=$(cd "$DIR/$v" && cargo tree -e normal,build --prefix none \
        --target x86_64-unknown-linux-gnu | sed 's/ (\*)$//; s/ (proc-macro)$//' |
        sort -u | grep -vc '^depcost-' || true)
    n_all=$(cd "$DIR/$v" && cargo tree -e normal,build --prefix none \
        --target all | sed 's/ (\*)$//; s/ (proc-macro)$//' |
        sort -u | grep -vc '^depcost-' || true)
    echo "CRATES variant=$v linux_x86_64=$n_linux all_targets=$n_all"
    (cd "$DIR/$v" && cargo tree -e normal,build --prefix none \
        --target x86_64-unknown-linux-gnu | sed 's/ (\*)$//; s/ (proc-macro)$//' |
        sort -u | { grep -v '^depcost-' || true; } | sed "s/^/TREE variant=$v /")
    (cd "$DIR/$v" && cargo metadata --format-version 1 --offline) |
        python3 -c '
import json, sys
m = json.load(sys.stdin)
for p in sorted(m["packages"], key=lambda p: (p["name"], p["version"])):
    if not p["name"].startswith("depcost-"):
        print("LICENSE variant=%s %s@%s %s" % (sys.argv[1], p["name"], p["version"], p["license"]))
' "$v"
done

for r in $(seq 1 "$ROUNDS"); do
    for v in $VARIANTS; do
        rm -rf "$DIR/$v/target"
        start=$(date +%s.%N)
        (cd "$DIR/$v" && cargo build --release --offline -q)
        end=$(date +%s.%N)
        echo "BUILD variant=$v round=$r wall_s=$(awk -v a="$start" -v b="$end" 'BEGIN { printf "%.2f", b - a }')" \
            "load=$(cut -d' ' -f1 /proc/loadavg)"
    done
done

for v in $VARIANTS; do
    bin=$DIR/$v/target/release/depcost-$v
    strip -o "$bin.stripped" "$bin"
    echo "SIZE variant=$v bytes=$(stat -c %s "$bin") stripped=$(stat -c %s "$bin.stripped")"
    echo "RUNS variant=$v output=$("$bin" "$URL" | tr ' ' ':')"
done

# What aws-lc-sys built with: its build script reports the builder.
out=$(find "$DIR/ureq/target/release/build" -path '*aws-lc-sys*' -name stdout | head -n 1)
echo "AWSLC builder=$(sed -n 's/^cargo:warning=Building with: //p' "$out")" \
    "objects=$(find "$(dirname "$(dirname "$out")")/out" -name '*.o' | wc -l)" \
    "assembly_objects=$(find "$(dirname "$(dirname "$out")")/out" -name '*-x86_64*.o' | wc -l)"
out=$(find "$DIR/ureq-ring/target/release/build" -path '*ring*' -name stdout | head -n 1)
echo "RING objects=$(find "$(dirname "$(dirname "$out")")/out" -name '*.o' | wc -l)"
echo "== depcost done at $(date -Is)"
