#!/usr/bin/env bash
# build.sh <target> [output] [part...]
# the parts are app, svpflow and rife, each one puts its files into the same package folder
set -euo pipefail

target="${1:?target is required}"
output="${2:-dist}"
parts=("${@:3}")
[[ ${#parts[@]} -gt 0 ]] || parts=(app svpflow rife)
xwin_version=v0.23.1
xwin_package=c492c6dfb7e5ac0eee586b796e0fc950ba13077e7f0bbb046f445d71790d5360
sdk_version=26.1
sdk_package=beee7212d265a6d2867d0236cc069314b38d5fb3486a6515734e76fa210c784c
svpflow_release=nightly-20261216-badc0de43f58
precotti_release=nightly-20261217-badc0de75185
inno_version=7.1.0
inno_package=0362a383ed217d4c4239b5933866dd96d3eb2102737da92f80f6057a4b40df2f

case "$target" in
  x86_64-unknown-linux-gnu)
    name=interpolini-linux-x86_64
    svpflow_package=baa82c32aa0cdb3cf2bad1f51d366fd40715696f54f394a6d4ee4db6cd3510e8
    precotti_package=4f1aa7c701329dc8e1cf64f1cfc3a1b2b993793f0e44e9a18b5293d0811f6aae
    exe='' prefix=lib suffix=.so
    ;;
  x86_64-pc-windows-msvc)
    name=interpolini-windows-x86_64
    svpflow_package=bfe72f4441e1e405b606902910272cc9f3eb52aea4438aba1b8771afc8e5fddd
    precotti_package=795dce46e0ca6fac23c0f1f33ca49a87d8caf03b8e49d6a99cc9b413506dc8db
    exe=.exe prefix='' suffix=.dll
    ;;
  aarch64-apple-darwin | x86_64-apple-darwin)
    name=interpolini-macos-arm64
    svpflow_package=317086e032049c817f4c801af7b9c9e6e14150f8e15dcbeb4e83718e0ffad270
    precotti_package=abc5ad976bcf1c8bacfd66a6b38375eae37cbefd871ca35697331c605044f6a1
    if [[ "$target" == x86_64-* ]]; then
      name=interpolini-macos-x86_64
      svpflow_package=75ac502a9452a742c0d894c0faf6b80dba102483d43101507c2473c8fa44c1d9
      precotti_package=81b59a4df9722ba1694d14b15a091778f2367abed76ebe77cdb47b681f778c0e
    fi
    exe='' prefix=lib suffix=.dylib
    export MACOSX_DEPLOYMENT_TARGET=12.0
    ;;
  *)
    echo 'unsupported target' >&2
    exit 1
    ;;
esac

root="$(pwd -P)"
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
python=python3
work="$root/target/ci"
if command -v cygpath > /dev/null 2>&1; then
  python=python
  root="$(cygpath -m "$root")"
  cargo_home="$(cygpath -m "$cargo_home")"
  work="$(cygpath -m "$work")"
fi
stage="$output/$name"
bin="$stage"
# on macos the app is a bundle, and all of its files are next to the program in it
[[ "$target" == *-apple-darwin ]] && bin="$stage/interpolini.app/Contents/MacOS"
mkdir -p "$work" "$bin" "$stage/licenses"
git() { command git -c safe.directory="$root" "$@"; }
sha() { sha256sum "$@" 2> /dev/null || shasum -a 256 "$@"; }
# stops when a download is not the file that is pinned
# an old bash, like the one of macos, does not stop for a test in [[ ]] alone
check() {
  if [[ "$(sha "$1" | cut -d' ' -f1)" != "$2" ]]; then
    echo "$1 does not have the pinned hash" >&2
    exit 1
  fi
}

flags=("--remap-path-prefix=$root=/src" "--remap-path-prefix=$cargo_home=/cargo")
need_app=false
for part in "${parts[@]}"; do
  [[ "$part" == app ]] && need_app=true
done
is_nightly=false
if $need_app && [[ "$(rustc -vV)" == *nightly* ]]; then
  is_nightly=true
  flags+=(-Z threads=0)
  export CARGO_UNSTABLE_CHECKSUM_FRESHNESS=true
fi
ensure_target() {
  local sysroot
  sysroot="$(rustc --print sysroot)"
  [[ -d "$sysroot/lib/rustlib/$1" ]] || rustup target add "$1"
}
case "$target" in
  x86_64-pc-windows-msvc)
    if $need_app && [[ "$(uname -s)" != Linux ]]; then
      msvc_bin="$(cygpath -u "${VCToolsInstallDir:?Windows build tools are not initialized}")/bin/Hostx64/x64"
      test -f "$msvc_bin/link.exe"
      export PATH="$msvc_bin:$PATH"
      CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$(cygpath -m "$msvc_bin/link.exe")"
      export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
    fi
    # the c runtime is inside the programs, so windows needs no extra package for it
    flags+=(-C target-cpu=x86-64-v3 -C target-feature=+crt-static -C link-arg=/Brepro)
    ;;
  x86_64-unknown-linux-gnu)
    flags+=(-C target-cpu=x86-64-v3 -C "link-arg=-Wl,--disable-new-dtags,-rpath,\$ORIGIN")
    if $is_nightly; then
      flags+=(-Z unstable-options -C linker-features=+lld)
    fi
    ;;
  aarch64-apple-darwin)
    flags+=(-C 'link-arg=-Wl,-rpath,@loader_path')
    ;;
  x86_64-apple-darwin)
    flags+=(-C target-cpu=x86-64-v3 -C 'link-arg=-Wl,-rpath,@loader_path')
    ;;
esac

# gets an archive, checks it against its pinned hash and unpacks it into the work folder
unpack() {
  curl --retry 5 --retry-all-errors --retry-delay 2 -fsSL "$1" -o "$work/download"
  check "$work/download" "$2"
  tar -xf "$work/download" -C "$work"
  rm "$work/download"
}

# on linux, macos is built with clang, lld and the apple sdk
build=(cargo build)
if $need_app && [[ "$target" == *-apple-darwin && "$(uname -s)" == Linux ]]; then
  export SDKROOT="${SDKROOT:-$work/MacOSX$sdk_version.sdk}"
  [[ -d "$SDKROOT" ]] || unpack "https://github.com/joseluisq/macosx-sdks/releases/download/$sdk_version/MacOSX$sdk_version.sdk.tar.xz" "$sdk_package"
  target_env="${target//-/_}"
  # shellcheck disable=SC2163
  export "CC_${target_env}=clang" "AR_${target_env}=llvm-ar" "RANLIB_${target_env}=llvm-ranlib"
  # shellcheck disable=SC2163
  export "CFLAGS_${target_env}=--target=$target --sysroot=$SDKROOT -mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET"
  # the step that reads the ffmpeg headers for rust needs the headers of the compiler and of the system
  headers="--target=$target --sysroot=$SDKROOT -isystem $(clang -print-resource-dir)/include -isystem $SDKROOT/usr/include"
  # shellcheck disable=SC2163
  export "BINDGEN_EXTRA_CLANG_ARGS_${target_env}=$headers"
  flags+=(
    -C linker=clang
    -C "link-arg=--target=$target"
    -C link-arg=-fuse-ld=lld
    -C "link-arg=--sysroot=$SDKROOT"
    -C "link-arg=-mmacosx-version-min=$MACOSX_DEPLOYMENT_TARGET"
  )
fi
# on linux, windows is built with clang and the sdk of microsoft, which cargo-xwin gets and sets up
if $need_app && [[ "$target" == x86_64-pc-windows-msvc && "$(uname -s)" == Linux ]]; then
  if ! command -v cargo-xwin > /dev/null 2>&1; then
    xwin="$work/cargo-xwin"
    if [[ ! -x "$xwin/cargo-xwin" ]]; then
      mkdir -p "$xwin"
      curl --retry 5 --retry-all-errors --retry-delay 2 -fsSL "https://github.com/rust-cross/cargo-xwin/releases/download/$xwin_version/cargo-xwin-$xwin_version.x86_64-unknown-linux-musl.tar.gz" -o "$work/download"
      check "$work/download" "$xwin_package"
      tar -xzf "$work/download" -C "$xwin"
      rm "$work/download"
    fi
    export PATH="$xwin:$PATH"
  fi
  export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$work/xwin}"
  ensure_target "$target"
  eval "$(cargo xwin env --target "$target")"
  # the flags of cargo-xwin stay, and one variable for all flags would replace them
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="$CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS ${flags[*]}"
else
  printf -v CARGO_ENCODED_RUSTFLAGS '%s\x1f' "${flags[@]}"
  export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS%$'\x1f'}"
fi
unset RUSTFLAGS
export CARGO_INCREMENTAL=0
SOURCE_DATE_EPOCH="$(git show -s --format=%ct HEAD)"
export SOURCE_DATE_EPOCH
export TZ=UTC
export LC_ALL=C

# the rife plugins and ffmpeg
precotti() {
  cooked="${PRECOTTI_DIR:-$work/precotti-$precotti_release-$target}"
  export FFMPEG_DIR="$cooked/ffmpeg"
  [[ -z "${PRECOTTI_DIR:-}" && ! -d "$cooked" ]] || return 0
  curl --retry 5 --retry-all-errors --retry-delay 2 -fsSL "https://github.com/Z1xus/precotti/releases/download/$precotti_release/$target.tar.gz" -o "$work/download"
  check "$work/download" "$precotti_package"
  mkdir "$cooked"
  # from a pipe: gnu tar takes a path with a drive letter for a host
  tar -xzf - -C "$cooked" < "$work/download"
  rm "$work/download"
}

app() {
  precotti
  ensure_target "$target"
  "${build[@]}" --release --locked --target "$target"
  cp "target/$target/release/interpolini$exe" "target/$target/release/interpolini-cli$exe" "$bin/"
  cp LICENSE "$stage/"
  if [[ "$target" == x86_64-pc-windows-msvc ]]; then
    cp "$FFMPEG_DIR/bin"/{avcodec,avformat,avutil,swscale,swresample}-*.dll "$bin/"
  else
    # the libraries with one number in their name, which is the name that the app asks for
    for library in "$FFMPEG_DIR"/lib/lib*; do
      if [[ "${library##*/}" =~ ^lib(avcodec|avformat|avutil|swscale|swresample)(\.so\.[0-9]+|\.[0-9]+\.dylib)$ ]]; then
        cp -L "$library" "$bin/"
      fi
    done
  fi
  if [[ "$target" == *-apple-darwin ]]; then
    mkdir -p "$stage/interpolini.app/Contents/Resources"
    cp assets/interpolini.icns "$stage/interpolini.app/Contents/Resources/"
    version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
    sed "s/VERSION/$version/" .github/Info.plist > "$stage/interpolini.app/Contents/Info.plist"
  fi
  cargo tree --locked --target "$target" -e normal,build --prefix none --format '{p}' \
    | "$python" .github/licenses.py "$cargo_home" > "$stage/licenses/crates.txt"
  cp "$FFMPEG_DIR/LICENSE.txt" "$stage/licenses/ffmpeg.txt"
  cp crates/core/words/LICENSE "$stage/licenses/bip39.txt"
  {
    echo "Commit: $(git rev-parse HEAD)"
    echo "Target: $target"
    if [[ -n "${SVPFLOW_DIR:-}" ]]; then
      echo "open-svpflow: local"
    else
      echo "open-svpflow: $svpflow_release"
    fi
    if [[ -n "${PRECOTTI_DIR:-}" ]]; then
      echo "precotti: local"
    else
      echo "precotti: $precotti_release"
    fi
    rustc -Vv
  } > "$bin/BUILD.txt"
}

svpflow() {
  local source="${SVPFLOW_DIR:-$work/open-svpflow-$svpflow_release-$target}"
  if [[ -z "${SVPFLOW_DIR:-}" && ! -d "$source" ]]; then
    curl --retry 5 --retry-all-errors --retry-delay 2 -fsSL "https://github.com/Z1xus/open-svpflow/releases/download/$svpflow_release/$target.zip" -o "$work/download"
    check "$work/download" "$svpflow_package"
    if command -v unzip > /dev/null 2>&1; then
      unzip -q "$work/download" -d "$source"
    else
      mkdir -p "$source"
      (cd "$source" && cmake -E tar xf "$work/download")
    fi
    rm "$work/download"
  fi
  cp "$source"/"$prefix"{open_svpflow,svpflow1_vs,svpflow2_vs}"$suffix" "$bin/"
  cp "$source/LICENSE" "$stage/licenses/open-svpflow.txt"
  cp "$source/CRATES.txt" "$stage/licenses/open-svpflow-crates.txt"
}

rife() {
  precotti
  cp -r "$cooked/bin/." "$bin/"
  cp "$cooked/licenses"/* "$stage/licenses/"
}

setup() {
  local inno="${INNO_DIR:-$work/inno-$inno_version}"
  if [[ "$(uname -s)" == Linux ]]; then
    local abs_out="$output"
    [[ "$inno" == /* ]] || inno="$root/$inno"
    [[ "$abs_out" == /* ]] || abs_out="$root/$abs_out"
    local -x WINEPREFIX="${WINEPREFIX:-$work/wine}"
    local -x WINEDEBUG=-all
    local -x WINEDLLOVERRIDES='mscoree,mshtml='
    if [[ ! -f "$inno/ISCC.exe" ]]; then
      mkdir -p "$inno"
      curl --retry 5 --retry-all-errors --retry-delay 2 -fsSL "https://github.com/jrsoftware/issrc/releases/download/is-${inno_version//./_}/innosetup-$inno_version-x64.exe" -o "$work/inno.exe"
      check "$work/inno.exe" "$inno_package"
      xvfb-run -a wine "$work/inno.exe" /VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER /PORTABLE=1 "/DIR=Z:${inno//\//\\}"
      rm "$work/inno.exe"
    fi
    wine "$inno/ISCC.exe" "/Doutput=Z:${abs_out//\//\\}" "/Dname=$name" .github/installer.iss
    return
  fi
  # bash must not change the options with a slash into paths
  local -x MSYS2_ARG_CONV_EXCL='*'
  if [[ ! -f "$inno/ISCC.exe" ]]; then
    curl --retry 5 --retry-all-errors --retry-delay 2 -fsSL "https://github.com/jrsoftware/issrc/releases/download/is-${inno_version//./_}/innosetup-$inno_version-x64.exe" -o "$work/inno.exe"
    check "$work/inno.exe" "$inno_package"
    "$work/inno.exe" /VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER /PORTABLE=1 "/DIR=$(cygpath -w "$inno")"
    rm "$work/inno.exe"
  fi
  "$inno/ISCC.exe" "/Doutput=$(cygpath -aw "$output")" "/Dname=$name" .github/installer.iss
}

for part in "${parts[@]}"; do
  case "$part" in
    app | svpflow | rife | setup) "$part" ;;
    *)
      echo "unknown part $part" >&2
      exit 1
      ;;
  esac
done
