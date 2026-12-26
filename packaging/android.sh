#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "$ANDROID_HOME" "$JAVA_HOME"
bin="$ANDROID_HOME/ndk/28.2.13676358/toolchains/llvm/prebuilt/linux-x86_64/bin"
export ANDROID_BUILD_TOOLS="$ANDROID_HOME/build-tools/35.0.1"
export ANDROID_JAR="$ANDROID_HOME/platforms/android-35/android.jar"
export CC_aarch64_linux_android="$bin/aarch64-linux-android28-clang"
export AR_aarch64_linux_android="$bin/llvm-ar"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
cargo clippy --release --locked --target aarch64-linux-android --lib
cargo build --release --locked --target aarch64-linux-android --lib
lib="target/aarch64-linux-android/release/libpeertalk.so"
for symbol in trust language boot command pixels pcm view; do
    "$bin/llvm-readelf" --dyn-syms -W "$lib" | grep " Java_org_peertalk_App_$symbol$"
done
"$bin/llvm-readelf" -lW "$lib" | awk '$1=="LOAD"{n++; if($NF!="0x4000")exit 1} END{if(!n)exit 1}'
python3 packaging/android.py "$lib" dist/PeerTalk-ARM64-test.apk
