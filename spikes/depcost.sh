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
#   spikes/depcost.sh trees
#
# Prints, per variant: the crates of `cargo tree` (normal and build
# dependencies, for Linux x86-64 and for every target), the license of every
# package (`cargo metadata`), the clean release build time of ROUNDS rounds
# (default 3) interleaved over the variants, the size of the binary, plain
# and stripped, and one run of it. Then what aws-lc-sys built with.
#
# With "trees", builds nothing: for the three binaries and for three ways of
# meeting IO-16 (bundled roots plus SSL_CERT_FILE), prints the crates per
# supported target (QR-9), the crates each adds to `ureq`, their licenses,
# the crates that compile native code (a build dependency on cc or cmake)
# or bind a system library (`links`, or a name ending in -sys), and whether
# ring is reachable from the `ureq` binary. The three ways:
#
#   ureq-root-certs   webpki-root-certs, whose DER certificates and those of
#                     SSL_CERT_FILE (read with ureq::tls::parse_pem) go to
#                     ureq's RootCerts::Specific;
#   ureq-platform     ureq's platform-verifier feature: the verifier of the
#                     operating system, not the bundled roots;
#   ureq-own-rustls   rustls and webpki-roots as direct dependencies, an own
#                     ClientConfig in a connector of ureq's unversioned
#                     transport API.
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
        ureq-root-certs)
            echo 'ureq = { version = "=3.6.0", default-features = false, features = ["rustls"] }'
            echo 'webpki-root-certs = "1"'
            ;;
        ureq-platform)
            echo 'ureq = { version = "=3.6.0", default-features = false, features = ["rustls", "platform-verifier"] }'
            ;;
        ureq-own-rustls)
            echo 'ureq = { version = "=3.6.0", default-features = false, features = ["rustls"] }'
            echo 'rustls = { version = "0.23", default-features = false, features = ["aws_lc_rs", "std", "tls12"] }'
            echo 'webpki-roots = "1"'
            ;;
        esac
    } > "$d/Cargo.toml"
    case $v in
    ureq-root-certs | ureq-platform | ureq-own-rustls)
        echo 'fn main() {}' > "$d/src/main.rs"
        ;;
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

# Crates of a variant for one target, or for every target with "all".
tree() {
    (cd "$DIR/$1" && cargo tree -e normal,build --prefix none --target "$2") |
        sed 's/ (\*)$//; s/ (proc-macro)$//' | sort -u | { grep -v '^depcost-' || true; }
}

TARGETS="x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-pc-windows-msvc"

trees() {
    echo "== tlsroots at $(date -u -Is)"
    echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
    for v in base ureq ureq-ring ureq-root-certs ureq-platform ureq-own-rustls; do
        make_variant "$v"
        (cd "$DIR/$v" && cargo generate-lockfile -q && cargo fetch -q)
        (cd "$DIR/$v" && cargo metadata --format-version 1 --offline) > "$DIR/$v/metadata.json"
        for t in $TARGETS all; do
            tree "$v" "$t" > "$DIR/$v/tree-$t.txt"
            echo "TARGETCRATES variant=$v target=$t crates=$(wc -l < "$DIR/$v/tree-$t.txt")"
        done
    done
    python3 -I - "$DIR" $TARGETS <<'PY'
import json, sys
root, targets = sys.argv[1], sys.argv[2:]
def crates(v, t):
    return {l.split()[0] for l in open(f"{root}/{v}/tree-{t}.txt") if l.strip()}
for v in ("ureq-root-certs", "ureq-platform", "ureq-own-rustls", "ureq-ring"):
    meta = json.load(open(f"{root}/{v}/metadata.json"))
    pkgs = {p["name"]: p for p in meta["packages"]}
    for t in targets:
        added = sorted(crates(v, t) - crates("ureq", t))
        native = []
        for name in sorted(crates(v, t)):
            p = pkgs.get(name)
            if p is None:
                continue
            build = {d["name"] for d in p["dependencies"] if d.get("kind") == "build"}
            if build & {"cc", "cmake"} or p.get("links") or name.endswith("-sys"):
                native.append(name)
        lic = ["%s:%s" % (a, pkgs[a]["license"].replace(" ", "_")) for a in added if a in pkgs]
        print(f"ADDED variant={v} target={t} count={len(added)} crates={','.join(added) or '-'}")
        print(f"ADDEDLICENSES variant={v} target={t} {' '.join(lic) or '-'}")
        print(f"NATIVE variant={v} target={t} {','.join(native) or '-'}")
PY
    echo "RINGPATH variant=ureq $(cd "$DIR/ureq" && cargo tree --target all -e all -i ring 2>&1 | head -n 1)"
    echo "== tlsroots done at $(date -u -Is)"
}

if [ "${1:-}" = trees ]; then
    trees
    exit 0
fi

echo "== depcost at $(date -u -Is)"
echo "COMMIT $(git rev-parse HEAD) dirty=$(git status --porcelain | wc -l)"
echo "RUST $(rustc -V) $(cargo -V)"
echo "TOOLS gcc=$(gcc -dumpfullversion 2>/dev/null || echo none)" \
    "cc=$(command -v cc || echo none) cmake=$(command -v cmake || echo none)" \
    "nasm=$(command -v nasm || echo none) clang=$(command -v clang || echo none)" \
    "go=$(command -v go || echo none) perl=$(command -v perl || echo none)"
echo "   load average: $(cut -d' ' -f1-3 /proc/loadavg | sed 's/ /, /g')"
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
out=$(find "$DIR/ureq/target/release/build/aws-lc-sys" -name stdout | head -n 1)
echo "AWSLC builder=$(sed -n 's/^cargo:warning=Building with: //p' "$out")" \
    "objects=$(find "$(dirname "$(dirname "$out")")/out" -name '*.o' | wc -l)"
out=$(find "$DIR/ureq-ring/target/release/build/ring" -name stdout | head -n 1)
echo "RING objects=$(find "$(dirname "$(dirname "$out")")/out" -name '*.o' | wc -l)"
echo "== depcost done at $(date -u -Is)"
