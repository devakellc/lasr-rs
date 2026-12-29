#!/usr/bin/env bash
# The wheel of the Python package for this machine, in a directory of the repository:
#
#   tools/release/wheel.sh dist
#
# On Linux in the image of the oldest glibc that is supported, 2.28, with the toolchain of
# this machine, which runs there: it needs docker, and rustup in the home directory.
set -euo pipefail
cd "$(dirname "$0")/../.."

if [ "$(uname -s)" != Linux ]; then
  python3 -m pip wheel --no-deps ./python --wheel-dir "$1"
  exit
fi

machine=$(uname -m)
case $machine in
  x86_64) digest=@sha256:277f0f39fe27975b3e40beaab66f459089f574bd0429b84baa319052a9fada8a ;;
  aarch64) digest=@sha256:26d6f1dc5123defd732bff3c3684b6b641176f73f1fedd14bf232193169de671 ;;
esac
docker run --rm --user "$(id -u):$(id -g)" --volume "$PWD:$PWD" --workdir "$PWD" \
  --volume "$HOME/.cargo:$HOME/.cargo" --volume "$HOME/.rustup:$HOME/.rustup" \
  --env HOME --env CARGO_INCREMENTAL --env "CARGO_TARGET_DIR=$PWD/target/manylinux" \
  --env "PATH=$HOME/.cargo/bin:/opt/rh/gcc-toolset-14/root/usr/bin:/usr/local/bin:/usr/bin:/bin" \
  "quay.io/pypa/manylinux_2_28_$machine$digest" \
  /opt/python/cp313-cp313/bin/python -m pip wheel --no-deps ./python --wheel-dir "$1"
# The build reads from the library which glibc it needs, and names the wheel by it.
ls "$1" | grep --extended-regexp "manylinux_2_(1[7-9]|2[0-8])_$machine"
