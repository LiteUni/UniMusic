#!/usr/bin/env bash
# Assemble and ad-hoc sign the UniMusic.app macOS bundle from the compiled binary

set -euo pipefail

err() {
  local timestamp
  timestamp="$(date +'%Y-%m-%dT%H:%M:%S%z')"
  echo "[${timestamp}]: $*" >&2
}

resolve_root() {
  if [[ -n ${DEVENV_ROOT:-} ]]; then
    printf '%s\n' "${DEVENV_ROOT}"
    return
  fi
  local script_dir
  script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  cd "${script_dir}/.." && pwd
}

resolve_version() {
  local root_dir="$1"
  if [[ -n ${UNIMUSIC_VERSION:-} ]]; then
    printf '%s\n' "${UNIMUSIC_VERSION}"
    return
  fi
  awk '
    /^\[/ { in_pkg = ($0 == "[package]") }
    in_pkg && /^version = ".*"$/ {
      sub(/^version = "/, "")
      sub(/"$/, "")
      print
      exit 0
    }
  ' "${root_dir}/app/narra.toml"
}

write_info_plist() {
  local plist_path="$1"
  local version="$2"

  cat >"${plist_path}" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>UniMusic</string>
  <key>CFBundleExecutable</key>
  <string>UniMusic</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIconName</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>io.github.mzwing.UniMusic</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>UniMusic</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${version}</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>26.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSAppTransportSecurity</key>
  <dict>
    <key>NSAllowsArbitraryLoadsInMedia</key>
    <true/>
    <key>NSAllowsLocalNetworking</key>
    <false/>
  </dict>
</dict>
</plist>
PLIST
}

main() {
  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  local bin_path="${root_dir}/build/UniMusic"
  local app_dir="${root_dir}/build/UniMusic.app"
  local contents_dir="${app_dir}/Contents"
  local macos_dir="${contents_dir}/MacOS"
  local resources_dir="${contents_dir}/Resources"

  local version
  version="$(resolve_version "${root_dir}")"
  if [[ -z ${version} ]]; then
    err "Unable to read version from ${root_dir}/app/narra.toml"
    exit 1
  fi
  if [[ ! -f ${bin_path} ]]; then
    err "Missing binary: ${bin_path}"
    exit 1
  fi

  rm -rf "${app_dir}"
  mkdir -p "${macos_dir}" "${resources_dir}"
  cp "${bin_path}" "${macos_dir}/UniMusic"
  strip -x "${macos_dir}/UniMusic"
  chmod +x "${macos_dir}/UniMusic"

  local icon_plist="${root_dir}/build/icon-info.plist"
  xcrun actool \
    --compile "${resources_dir}" \
    --platform macosx \
    --minimum-deployment-target 26.0 \
    --app-icon AppIcon \
    --output-partial-info-plist "${icon_plist}" \
    "${root_dir}/app/AppIcon.icon" >/dev/null
  rm -f "${icon_plist}"

  if [[ ! -f "${resources_dir}/AppIcon.icns" || ! -f "${resources_dir}/Assets.car" ]]; then
    err "Failed to compile AppIcon assets into ${resources_dir}"
    exit 1
  fi

  write_info_plist "${contents_dir}/Info.plist" "${version}"
  codesign --force --deep --sign - "${app_dir}"
}

main "$@"
