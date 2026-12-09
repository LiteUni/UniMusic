#!/usr/bin/env bash
# Package UniMusic.app into a styled distributable DMG image

set -euo pipefail

WORK_DIR=""
MNT_DIR=""

err() {
  local timestamp
  timestamp="$(date +'%Y-%m-%dT%H:%M:%S%z')"
  echo "[${timestamp}]: $*" >&2
}

cleanup() {
  if [[ -n ${MNT_DIR} && -d ${MNT_DIR} ]]; then
    hdiutil detach "${MNT_DIR}" -quiet >/dev/null 2>&1 \
      || hdiutil detach "${MNT_DIR}" -force -quiet >/dev/null 2>&1 \
      || true
  fi
  if [[ -n ${WORK_DIR} && -d ${WORK_DIR} ]]; then
    rm -rf "${WORK_DIR}"
  fi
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
  local app_dir="$1"
  if [[ -n ${UNIMUSIC_VERSION:-} ]]; then
    printf '%s\n' "${UNIMUSIC_VERSION}"
    return
  fi
  /usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "${app_dir}/Contents/Info.plist"
}

build_fallback_dmg() {
  local vol_name="$1"
  local icns_path="$2"
  local dmg_path="$3"
  local stage_dir="$4"

  ln -s /Applications "${stage_dir}/Applications"
  if [[ -f ${icns_path} ]]; then
    cp "${icns_path}" "${stage_dir}/.VolumeIcon.icns"
    /usr/bin/SetFile -c icnC "${stage_dir}/.VolumeIcon.icns" 2>/dev/null || true
  fi

  local rw_dmg="${WORK_DIR}/rw.dmg"
  local styled=0
  if hdiutil create -volname "${vol_name}" -srcfolder "${stage_dir}" -ov -format UDRW "${rw_dmg}" >/dev/null 2>&1; then
    mkdir -p "${MNT_DIR}"
    if hdiutil attach -readwrite -noverify -noautoopen -mountpoint "${MNT_DIR}" "${rw_dmg}" >/dev/null 2>&1; then
      /usr/bin/SetFile -a C "${MNT_DIR}" 2>/dev/null || true
      osascript >/dev/null 2>&1 <<APPLESCRIPT || true
tell application "Finder"
  tell disk "${vol_name}"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set the bounds of container window to {200, 120, 720, 440}
    set opts to the icon view options of container window
    set arrangement of opts to not arranged
    set icon size of opts to 110
    set position of item "UniMusic.app" of container window to {130, 150}
    set position of item "Applications" of container window to {390, 150}
    close
    open
    update without registering applications
  end tell
end tell
APPLESCRIPT
      sync
      hdiutil detach "${MNT_DIR}" -quiet >/dev/null 2>&1 \
        || hdiutil detach "${MNT_DIR}" -force -quiet >/dev/null 2>&1 \
        || true
      if hdiutil convert "${rw_dmg}" -format UDZO -imagekey zlib-level=9 -ov -o "${dmg_path}" >/dev/null 2>&1; then
        styled=1
      fi
    fi
  fi

  if ((styled == 0)); then
    hdiutil detach "${MNT_DIR}" -force -quiet >/dev/null 2>&1 || true
    rm -f "${stage_dir}/.VolumeIcon.icns"
    hdiutil create -volname "${vol_name}" -srcfolder "${stage_dir}" -ov -format UDZO "${dmg_path}" >/dev/null
  fi
}

main() {
  trap cleanup EXIT

  local root_dir
  root_dir="$(resolve_root)"
  local app_dir="${root_dir}/build/UniMusic.app"
  if [[ ! -d ${app_dir} ]]; then
    err "Missing app bundle: ${app_dir}"
    exit 1
  fi

  local version
  version="$(resolve_version "${app_dir}")"
  if [[ -z ${version} ]]; then
    err "Unable to read CFBundleShortVersionString from ${app_dir}/Contents/Info.plist"
    exit 1
  fi

  local arch
  arch="$(uname -m)"
  local dmg_path="${root_dir}/build/UniMusic-${version}-${arch}.dmg"

  WORK_DIR="$(mktemp -d)"
  local stage_dir="${WORK_DIR}/stage"
  MNT_DIR="${WORK_DIR}/mnt"
  local vol_name="UniMusic"
  local icns_path="${app_dir}/Contents/Resources/AppIcon.icns"

  mkdir -p "${stage_dir}"
  ditto "${app_dir}" "${stage_dir}/UniMusic.app"
  rm -f "${dmg_path}"

  local created=0
  if command -v create-dmg >/dev/null 2>&1; then
    local -a dmg_args=(
      --volname "${vol_name}"
      --window-size 520 320
      --icon-size 110
      --icon "UniMusic.app" 130 150
      --app-drop-link 390 150
    )
    if [[ -f ${icns_path} ]]; then
      dmg_args+=(--volicon "${icns_path}")
    fi
    dmg_args+=(--no-internet-enable "${dmg_path}" "${stage_dir}")

    if create-dmg "${dmg_args[@]}" >/dev/null 2>&1; then
      created=1
    fi
  fi
  if ((created == 0)); then
    build_fallback_dmg "${vol_name}" "${icns_path}" "${dmg_path}" "${stage_dir}"
  fi

  if [[ ! -f ${dmg_path} ]]; then
    err "Failed to create DMG: ${dmg_path}"
    exit 1
  fi

  local size_str
  size_str="$(du -h "${dmg_path}" | awk '{print $1}')"
  echo "DMG created: ${dmg_path} (${size_str})"
}

main "$@"
