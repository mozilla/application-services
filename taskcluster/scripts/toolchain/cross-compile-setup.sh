#!/bin/bash

set -eux

export PATH=$PATH:/builds/worker/clang/bin
export MACOS_SDK=/builds/worker/MacOSX27.2.sdk
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_NSS_STATIC=1
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_NSS_DIR=/builds/worker/checkouts/vcs/libs/desktop/darwin/nss
# x86_64 Darwin
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_MACOSX_DEPLOYMENT_TARGET=11.0
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_CC=/builds/worker/clang/bin/clang-23
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_TOOLCHAIN_PREFIX=/builds/worker/cctools/bin
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_AR=/builds/worker/cctools/bin/x86_64-apple-darwin-ar
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_RANLIB=/builds/worker/cctools/bin/x86_64-apple-darwin-ranlib
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_LD_LIBRARY_PATH=/builds/worker/clang/lib
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_RUSTFLAGS="-C linker=/builds/worker/clang/bin/clang-23 -C link-arg=-fuse-ld=/builds/worker/cctools/bin/x86_64-apple-darwin-ld -C link-arg=-B -C link-arg=/builds/worker/cctools/bin -C link-arg=-target -C link-arg=x86_64-apple-darwin -C link-arg=-isysroot -C link-arg=${MACOS_SDK} -C link-arg=-Wl,-syslibroot,${MACOS_SDK} -C link-arg=-Wl,-dead_strip"
# For ring's use of `cc`.
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_CFLAGS_x86_64_apple_darwin="-B /builds/worker/cctools/bin -target x86_64-apple-darwin -isysroot ${MACOS_SDK} -Wl,-syslibroot,${MACOS_SDK} -Wl,-dead_strip"
# Pass bindgen a `--sysroot` argument so that it can find the include files when cross-compiling.
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_APPLE_DARWIN_BINDGEN_EXTRA_CLANG_ARGS="--sysroot ${MACOS_SDK}"

# x86_64 Windows
# The wrong linker gets used otherwise: https://github.com/rust-lang/rust/issues/33465.
export ORG_GRADLE_PROJECT_RUST_ANDROID_GRADLE_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS="-C linker=x86_64-w64-mingw32-gcc"

# Ensure we're compiling dependencies in non-debug mode.
# This is required for rkv/lmdb to work correctly on Android targets and not link to unavailable symbols.
export TARGET_CFLAGS="-DNDEBUG"

# Install clang and a port of cctools into.
# cribbed from glean https://github.com/mozilla/glean/blob/b5faa56305a3a500e49fc02509001c95fde32ee6/taskcluster/scripts/cross-compile-setup.sh
# The toolchains' .latest index routes are shared by every Gecko branch (an esr build can take them over), so use
# the tasks mozilla-central's nightly graph uses.
pushd /builds/worker
curl -sfSL --retry 5 --retry-delay 10 -o label-to-taskid.json \
    https://firefox-ci-tc.services.mozilla.com/api/index/v1/task/gecko.v2.mozilla-central.latest.taskgraph.decision-nightly-all/artifacts/public%2Flabel-to-taskid.json
fetch_central_toolchain() {
  local task
  task=$(python3 -c 'import json, sys; print(json.load(open("label-to-taskid.json"))[sys.argv[1]])' "toolchain-$1")
  curl -sfSL --retry 5 --retry-delay 10 -o "$2.tar.zst" \
      "https://firefox-ci-tc.services.mozilla.com/api/queue/v1/task/${task}/artifacts/public%2Fbuild%2F$2.tar.zst"
  tar -I zstd -xf "$2.tar.zst"
  rm "$2.tar.zst"
}
fetch_central_toolchain linux64-cctools-port cctools
fetch_central_toolchain linux64-clang-23 clang
rm label-to-taskid.json

popd

set +eu
