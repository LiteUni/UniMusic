#!/usr/bin/env bash
# Sync or verify workspace versions from app/narra.toml across Cargo, Narra, and TypeScript manifests

set -euo pipefail

TMP_FILE=""

err() {
  local timestamp
  timestamp="$(date +'%Y-%m-%dT%H:%M:%S%z')"
  echo "[${timestamp}]: $*" >&2
}

cleanup() {
  if [[ -n ${TMP_FILE} && -f ${TMP_FILE} ]]; then
    rm -f "${TMP_FILE}"
  fi
}

resolve_root() {
  if [[ -n ${DEVENV_ROOT:-} ]]; then
    printf '%s\n' "${DEVENV_ROOT}"
    return
  fi
  local script_dir
  script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  cd -- "${script_dir}/.." && pwd
}

read_toml_section_version() {
  local file="$1"
  local target_section="$2"

  awk -v sec_target="${target_section}" '
    /^\[/ { sec = $0 }
    sec == sec_target && /^version = ".*"$/ {
      sub(/^version = "/, "")
      sub(/"$/, "")
      print
      exit 0
    }
  ' "${file}"
}

apply_or_check_awk() {
  local check_only="$1"
  local file="$2"
  shift 2

  TMP_FILE="$(mktemp)"
  if ! awk "$@" "${file}" >"${TMP_FILE}"; then
    err "Failed to process version in ${file}"
    return 1
  fi

  if ((check_only == 1)); then
    if ! cmp -s "${TMP_FILE}" "${file}"; then
      rm -f "${TMP_FILE}"
      TMP_FILE=""
      err "Version mismatch in ${file} (run sync-version to update)"
      return 1
    fi
  elif ! cmp -s "${TMP_FILE}" "${file}"; then
    cat "${TMP_FILE}" >"${file}"
  fi

  rm -f "${TMP_FILE}"
  TMP_FILE=""
}

sync_toml_section_version() {
  local check_only="$1"
  local file="$2"
  local target_section="$3"
  local version="$4"

  apply_or_check_awk "${check_only}" "${file}" -v sec_target="${target_section}" -v ver="${version}" '
    /^\[/ { sec = $0 }
    sec == sec_target && /^version = ".*"$/ {
      print "version = \"" ver "\""
      count++
      next
    }
    { print }
    END { exit (count == 1 ? 0 : 1) }
  '
}

sync_cargo_lock() {
  local check_only="$1"
  local file="$2"
  local version="$3"

  apply_or_check_awk "${check_only}" "${file}" -v ver="${version}" '
    function flush_block(    i) {
      if (buf_len == 0) {
        return
      }
      if (!has_src && ver_idx > 0) {
        buf[ver_idx] = "version = \"" ver "\""
        count++
      }
      for (i = 1; i <= buf_len; i++) {
        print buf[i]
      }
      buf_len = 0
      ver_idx = 0
      has_src = 0
    }
    /^\[\[package\]\]$/ {
      flush_block()
      in_pkg = 1
    }
    in_pkg {
      buf[++buf_len] = $0
      if ($0 ~ /^version = ".*"$/ && ver_idx == 0) {
        ver_idx = buf_len
      } else if ($0 ~ /^source = /) {
        has_src = 1
      }
      next
    }
    { print }
    END {
      flush_block()
      exit (count > 0 ? 0 : 1)
    }
  '
}

sync_pattern_line() {
  local check_only="$1"
  local file="$2"
  local pattern="$3"
  local replacement="$4"

  apply_or_check_awk "${check_only}" "${file}" -v pat="${pattern}" -v rep="${replacement}" '
    $0 ~ pat && count == 0 {
      print rep
      count++
      next
    }
    { print }
    END { exit (count == 1 ? 0 : 1) }
  '
}

main() {
  trap cleanup EXIT

  local check_only=0
  if (($# == 1)) && [[ $1 == "--check" ]]; then
    check_only=1
  elif (($# != 0)); then
    err "Usage: sync-version [--check]"
    exit 2
  fi

  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  local version
  version="$(read_toml_section_version "${root_dir}/app/narra.toml" "[package]")"
  local semver_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'
  if [[ -z ${version} ]] || [[ ! ${version} =~ ${semver_re} ]]; then
    err "Invalid or missing version in ${root_dir}/app/narra.toml: ${version}"
    exit 1
  fi

  sync_toml_section_version "${check_only}" "${root_dir}/Cargo.toml" "[workspace.package]" "${version}"
  sync_cargo_lock "${check_only}" "${root_dir}/Cargo.lock" "${version}"
  sync_pattern_line \
    "${check_only}" \
    "${root_dir}/app/src/version.nra" \
    '^export const APP_VERSION: string = ".*"$' \
    "export const APP_VERSION: string = \"${version}\""
  sync_pattern_line \
    "${check_only}" \
    "${root_dir}/crates/plugin-js/prelude/package.json" \
    '^  "version": ".*",$' \
    "  \"version\": \"${version}\","
  sync_pattern_line \
    "${check_only}" \
    "${root_dir}/crates/plugin-js/prelude/src/runtime/compile.ts" \
    "^    appVersion: '.*',\$" \
    "    appVersion: '${version}',"
}

main "$@"
