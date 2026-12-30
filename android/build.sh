#!/usr/bin/env bash
# Builds build/mihon-rpc.apk without Gradle.
#
# Needs: ANDROID_HOME (SDK with build-tools + a platform), ANDROID_NDK_HOME,
#        JDK 17+, cargo-ndk, and the Rust Android targets:
#          rustup target add aarch64-linux-android armv7-linux-androideabi
#          cargo install cargo-ndk
#
# Optional: KEYSTORE / KEYSTORE_PASS to sign with a fixed key (needed so that
# updates install over the old app), VERSION_CODE, SKIP_NATIVE=1 (compile the
# Java and resources only; the resulting APK will NOT run).
set -euo pipefail
cd "$(dirname "$0")"

out=build
# Use a fresh work folder each run instead of deleting an old one.
mkdir -p "$out"
work="$(mktemp -d "$out/work.XXXXXX")"
mkdir -p "$work/classes" "$work/apk"

latest() { ls -d "$1"/* 2>/dev/null | sort -V | tail -1 || true; }
tools="${BUILD_TOOLS:-$(latest "${ANDROID_HOME:-/nonexistent}/build-tools")}"
jar="${ANDROID_JAR:-$(latest "${ANDROID_HOME:-/nonexistent}/platforms")/android.jar}"
[ -f "$jar" ] || { echo "android.jar not found: set ANDROID_HOME or ANDROID_JAR" >&2; exit 1; }
tool() { if [ -n "$tools" ] && [ -x "$tools/$1" ]; then echo "$tools/$1"; else command -v "$1"; fi; }

if [ "${SKIP_NATIVE:-0}" != 1 ]; then
    # 16 KB page alignment, required by newer Android devices.
    (cd native && RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384" \
        cargo ndk -t arm64-v8a -t armeabi-v7a --platform 24 -o "../$work/apk/lib" build --release)
fi

"$(tool aapt2)" compile --dir res -o "$work/res.zip"
"$(tool aapt2)" link -I "$jar" --manifest AndroidManifest.xml \
    --min-sdk-version 24 --target-sdk-version 34 \
    --version-code "${VERSION_CODE:-1}" --version-name "0.1.${VERSION_CODE:-1}" \
    -o "$work/unsigned.apk" "$work/res.zip"

javac -encoding utf-8 -source 8 -target 8 -Xlint:-options \
    -classpath "$jar" -d "$work/classes" src/io/github/bandit4420/mihonrpc/*.java

if d8="$(tool d8)"; then
    "$d8" --release --min-api 24 --lib "$jar" --output "$work/apk" \
        $(find "$work/classes" -name '*.class')
else
    "$(tool dalvik-exchange)" --dex --min-sdk-version=24 \
        --output="$work/apk/classes.dex" "$work/classes"
fi

(cd "$work/apk" && zip -qr ../unsigned.apk .)
"$(tool zipalign)" -f -p 4 "$work/unsigned.apk" "$work/aligned.apk"

key="${KEYSTORE:-$out/debug.keystore}"
pass="${KEYSTORE_PASS:-android}"
if [ ! -f "$key" ]; then
    keytool -genkeypair -keystore "$key" -storepass "$pass" -keypass "$pass" \
        -alias key -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=mihon-rpc"
fi
"$(tool apksigner)" sign --ks "$key" --ks-pass "pass:$pass" \
    --out "$out/mihon-rpc.apk" "$work/aligned.apk"
"$(tool apksigner)" verify "$out/mihon-rpc.apk"
echo "Built android/$out/mihon-rpc.apk"
