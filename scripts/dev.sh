#!/usr/bin/env bash
# Hot-reload dev runner and incremental builder for Sapling packages and UniMusic

set -euo pipefail

resolve_root() {
  if [[ -n ${DEVENV_ROOT:-} ]]; then
    printf '%s\n' "${DEVENV_ROOT}"
    return
  fi
  local script_dir
  script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  cd -- "${script_dir}/.." && pwd
}

resolve_target() {
  local root_dir="$1"
  local raw="$2"

  case "${raw}" in
    app | "")
      TARGET_NAME="app"
      PKG_DIR="${root_dir}/app"
      BUNDLE_NAME="UniMusic"
      BUNDLE_ID="io.github.mzwing.UniMusic"
      NEEDS_CORE=1
      IS_AGENT=1
      ;;
    demo)
      TARGET_NAME="demo"
      PKG_DIR="${root_dir}/sapling/examples/demo"
      BUNDLE_NAME="SaplingDemo"
      BUNDLE_ID="io.github.mzwing.SaplingDemo"
      NEEDS_CORE=0
      IS_AGENT=0
      ;;
    gallery)
      TARGET_NAME="gallery"
      PKG_DIR="${root_dir}/sapling/examples/gallery"
      BUNDLE_NAME="SaplingGallery"
      BUNDLE_ID="io.github.mzwing.SaplingGallery"
      NEEDS_CORE=0
      IS_AGENT=0
      ;;
    *)
      if [[ -d ${raw} ]]; then
        local abs_pkg
        abs_pkg="$(cd -- "${raw}" && pwd)"
        local pkg_base
        pkg_base="$(basename -- "${abs_pkg}")"
        TARGET_NAME="${pkg_base}"
        PKG_DIR="${abs_pkg}"
        BUNDLE_NAME="SaplingDev-${pkg_base}"
        BUNDLE_ID="io.github.mzwing.SaplingDev.${pkg_base}"
        NEEDS_CORE=0
        IS_AGENT=0
      else
        printf 'Unknown dev target or missing package directory: %s\n' "${raw}" >&2
        exit 2
      fi
      ;;
  esac
}

compile_objc_incremental() {
  local src_path="$1"
  local obj_path="$2"
  shift 2
  local -a include_flags=("$@")

  local obj_dir
  obj_dir="$(dirname -- "${obj_path}")"
  mkdir -p "${obj_dir}"

  local needs_compile=0
  if [[ ! -f ${obj_path} || ${src_path} -nt ${obj_path} ]]; then
    needs_compile=1
  else
    local hdr
    for hdr in ${HEADER_FILES[@]+"${HEADER_FILES[@]}"}; do
      if [[ ${hdr} -nt ${obj_path} ]]; then
        needs_compile=1
        break
      fi
    done
  fi

  if ((needs_compile == 1)); then
    xcrun clang \
      -fobjc-arc \
      -mmacosx-version-min=26.0 \
      -Wall \
      -Wextra \
      -Wpedantic \
      -Wshadow \
      -Wstrict-prototypes \
      -Wimplicit-retain-self \
      -Wunreachable-code \
      -Werror \
      "${include_flags[@]}" \
      -g -O0 -c "${src_path}" -o "${obj_path}"
  fi
}

write_hot_plist() {
  local plist_path="$1"
  local exe_name="$2"
  local bundle_id="$3"
  local is_agent="$4"
  local icon_entries=""

  if ((NEEDS_CORE == 1)); then
    icon_entries=$'  <key>CFBundleIconFile</key>\n  <string>AppIcon</string>\n  <key>CFBundleIconName</key>\n  <string>AppIcon</string>'
  fi
  local lsui="false"
  if ((is_agent == 1)); then
    lsui="true"
  fi

  cat >"${plist_path}" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>${exe_name}</string>
  <key>CFBundleExecutable</key>
  <string>${exe_name}</string>
${icon_entries}
  <key>CFBundleIdentifier</key>
  <string>${bundle_id}</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>${exe_name}</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.2-dev</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>26.0</string>
  <key>LSUIElement</key>
  <${lsui}/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoads</key>
    <true/>
  </dict>
</dict>
</plist>
PLIST
}

collect_headers_in_dir() {
  local dir="$1"
  if [[ ! -d ${dir} ]]; then
    return
  fi
  local hdr
  for hdr in "${dir}"/*.h; do
    if [[ -f ${hdr} ]]; then
      HEADER_FILES+=("${hdr}")
    fi
  done
}

compile_objc_dir() {
  local src_dir="$1"
  local obj_root="$2"
  local prefix="$3"
  shift 3
  local -a include_flags=("$@")
  if [[ ! -d ${src_dir} ]]; then
    return
  fi
  local src
  local base
  local obj
  for src in "${src_dir}"/*.m; do
    if [[ -f ${src} ]]; then
      base="$(basename -- "${src}")"
      obj="${obj_root}/${prefix}_${base%.m}.o"
      compile_objc_incremental "${src}" "${obj}" "${include_flags[@]}"
      OBJ_FILES+=("${obj}")
    fi
  done
}

build_host_bundle() {
  local root_dir="$1"
  local obj_root="${root_dir}/build/hot/obj/${TARGET_NAME}"
  local app_dir="${root_dir}/build/hot/${BUNDLE_NAME}.app"
  local contents_dir="${app_dir}/Contents"
  local macos_dir="${contents_dir}/MacOS"
  local resources_dir="${contents_dir}/Resources"
  local host_bin="${macos_dir}/${BUNDLE_NAME}"
  local next_bin="${host_bin}.next"

  mkdir -p "${obj_root}" "${macos_dir}" "${resources_dir}"

  if ((NEEDS_CORE == 1)) && [[ ! -f "${root_dir}/target/release/libunimusic_core.a" ]]; then
    cargo build --release --manifest-path "${root_dir}/Cargo.toml" -p unimusic-core
  fi

  if ((NEEDS_CORE == 1)) && [[ ! -f "${resources_dir}/Assets.car" ]]; then
    local icon_plist="${root_dir}/build/hot/icon-info.plist"
    xcrun actool \
      --compile "${resources_dir}" \
      --platform macosx \
      --minimum-deployment-target 26.0 \
      --app-icon AppIcon \
      --output-partial-info-plist "${icon_plist}" \
      "${root_dir}/app/AppIcon.icon" >/dev/null
    rm -f "${icon_plist}"
  fi

  write_hot_plist "${contents_dir}/Info.plist" "${BUNDLE_NAME}" "${BUNDLE_ID}" "${IS_AGENT}"

  local -a include_flags=(
    "-I${root_dir}/sapling/include"
    "-I${root_dir}/sapling/native"
  )
  if [[ -d "${PKG_DIR}/native" ]]; then
    include_flags+=("-I${PKG_DIR}/native")
  fi

  HEADER_FILES=()
  collect_headers_in_dir "${root_dir}/sapling/include"
  collect_headers_in_dir "${root_dir}/sapling/native"
  collect_headers_in_dir "${PKG_DIR}/native"

  OBJ_FILES=()
  compile_objc_dir "${root_dir}/sapling/native" "${obj_root}" "sapling" "${include_flags[@]}"
  local host_obj="${obj_root}/hot_host.o"
  compile_objc_incremental "${root_dir}/sapling/dev/hot_host.m" "${host_obj}" "${include_flags[@]}"
  OBJ_FILES+=("${host_obj}")
  compile_objc_dir "${PKG_DIR}/native" "${obj_root}" "pkg" "${include_flags[@]}"

  local -a core_link=()
  if ((NEEDS_CORE == 1)); then
    core_link=("-Wl,-force_load,${root_dir}/target/release/libunimusic_core.a")
  fi

  local -a frameworks=(
    -framework AppKit
    -framework AVFoundation
    -framework CoreMedia
    -framework CoreServices
    -framework MediaPlayer
    -framework Carbon
    -framework ServiceManagement
    -framework Security
    -framework SystemConfiguration
    -framework CoreFoundation
    -framework QuartzCore
    -framework ImageIO
    -framework UniformTypeIdentifiers
  )
  local -a libs=(
    -liconv
    -lSystem
    -lc
    -lm
  )

  xcrun clang \
    -mmacosx-version-min=26.0 \
    -Wl,-export_dynamic \
    "${OBJ_FILES[@]}" \
    ${core_link[@]+"${core_link[@]}"} \
    "${frameworks[@]}" \
    "${libs[@]}" \
    -o "${next_bin}"
  mv -f "${next_bin}" "${host_bin}"
  chmod +x "${host_bin}"
  HOST_BIN="${host_bin}"
}

build_guest_dylib() {
  local pkg_dir="$1"
  local out_dylib="$2"
  local out_dir
  out_dir="$(dirname -- "${out_dylib}")"
  mkdir -p "${out_dir}"

  local tmp_c="${out_dylib%.dylib}.c"
  narrac emit "${pkg_dir}" >"${tmp_c}"
  xcrun clang \
    -dynamiclib \
    -undefined dynamic_lookup \
    -DNARRA_PLAIN_MALLOC=1 \
    -Dmain=SPLHotGuestMain \
    -mmacosx-version-min=26.0 \
    -Wno-unused-function \
    -Wno-unused-parameter \
    -Wno-sign-compare \
    -g -O0 \
    "${tmp_c}" \
    -o "${out_dylib}"
  rm -f "${tmp_c}"
}

main() {
  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  local mode="${1:-}"
  case "${mode}" in
    --internal-build-guest)
      build_guest_dylib "$2" "$3"
      return
      ;;
    --internal-build-host)
      resolve_target "${root_dir}" "$2"
      build_host_bundle "${root_dir}"
      build_guest_dylib "${PKG_DIR}" "$4"
      return
      ;;
    --build-only)
      resolve_target "${root_dir}" "${2:-app}"
      build_host_bundle "${root_dir}"
      local out_dylib="${root_dir}/build/hot/guest-${TARGET_NAME}-1.dylib"
      build_guest_dylib "${PKG_DIR}" "${out_dylib}"
      printf 'Built hot host: %s\nBuilt guest dylib: %s\n' "${HOST_BIN}" "${out_dylib}"
      return
      ;;
    *)
      resolve_target "${root_dir}" "${1:-app}"
      ;;
  esac

  local hot_dir="${root_dir}/build/hot"
  mkdir -p "${hot_dir}"
  rm -f "${hot_dir}/guest-${TARGET_NAME}-"*.dylib "${hot_dir}/state-${TARGET_NAME}-"*.json

  build_host_bundle "${root_dir}"
  local init_dylib="${hot_dir}/guest-${TARGET_NAME}-1.dylib"
  build_guest_dylib "${PKG_DIR}" "${init_dylib}"

  exec "${HOST_BIN}" \
    --root "${root_dir}" \
    --pkg "${PKG_DIR}" \
    --name "${TARGET_NAME}" \
    --dylib "${init_dylib}" \
    --host-bin "${HOST_BIN}"
}

main "$@"
