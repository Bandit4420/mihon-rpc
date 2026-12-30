#!/usr/bin/env bash
# Tests the JNI bridge on the desktop (no Android SDK needed, only Rust + JDK).
set -euo pipefail
cd "$(dirname "$0")/.."
(cd native && cargo build)
classes="$(mktemp -d)"
javac -d "$classes" src/io/github/bandit4420/mihonrpc/Native.java test/BridgeTest.java
java -Djava.library.path=native/target/debug -cp "$classes" io.github.bandit4420.mihonrpc.BridgeTest
