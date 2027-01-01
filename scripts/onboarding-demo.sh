set -euo pipefail
cd "$(dirname "$0")/.."

DIR=/tmp/space-onboarding-demo
IPC=27931

echo "▸ building…"
cargo build -p space -q

rm -rf "$DIR"
mkdir -p "$DIR"
echo "▸ opening a fresh install (data in $DIR)"

exec env SPACE_DATA_DIR="$DIR/data" SPACE_IPC_PORT=$IPC SPACE_EMBED_ENGINE=1 \
  ${1:+SPACE_ONBOARDING=$1} RUST_LOG=warn \
  ./target/debug/space
