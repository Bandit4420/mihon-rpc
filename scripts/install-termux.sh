#!/data/data/com.termux/files/usr/bin/bash
set -euo pipefail

echo "Installing mihon-rpc dependencies in Termux..."
pkg update -y
pkg install -y rust pkg-config git sqlite

echo "Building optimized release binary..."
cargo build --release

mkdir -p "$PREFIX/bin"
install -m 755 target/release/mihon-rpc "$PREFIX/bin/mihon-rpc"

echo "Initializing default config..."
mihon-rpc init || true

echo ""
echo "Done! Next steps:"
echo "  1. Edit ~/.config/mihon-rpc/config.toml and set discord.client_id"
echo "  2. Run: mihon-rpc auth --manual"
echo "  3. Start watcher (no localhost server, connects only while Mihon is open):"
echo "       mihon-rpc watch"
echo "     (Uses Shizuku 'rish' or root 'su' automatically when available.)"
