#!/usr/bin/env bash
# Bump workspace versions, commit, create an annotated tag, and push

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

rewrite_with_awk() {
  local file="$1"
  shift
  TMP_FILE="$(mktemp)"

  if ! awk "$@" "${file}" >"${TMP_FILE}"; then
    err "Failed to update version in ${file}"
    exit 1
  fi
  cat "${TMP_FILE}" >"${file}"
  rm -f "${TMP_FILE}"
  TMP_FILE=""
}

rewrite_toml_section_version() {
  local file="$1"
  local target_section="$2"
  local version="$3"

  rewrite_with_awk "${file}" -v sec_target="${target_section}" -v ver="${version}" '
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

rewrite_cargo_lock() {
  local file="$1"
  local version="$2"

  rewrite_with_awk "${file}" -v ver="${version}" '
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

rewrite_pattern_line() {
  local file="$1"
  local pattern="$2"
  local replacement="$3"

  rewrite_with_awk "${file}" -v pat="${pattern}" -v rep="${replacement}" '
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

  if (($# != 1)); then
    err "Usage: release <version>"
    exit 1
  fi

  local version="${1#v}"
  local semver_re='^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'
  if [[ ! ${version} =~ ${semver_re} ]]; then
    err "Invalid SemVer version: $1"
    exit 1
  fi
  local tag="v${version}"

  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  local -a version_files=(
    "Cargo.toml"
    "Cargo.lock"
    "app/narra.toml"
    "sapling/narra.toml"
    "app/src/version.nra"
    "crates/plugin-js/prelude/package.json"
    "crates/plugin-js/prelude/src/runtime/compile.ts"
  )

  if ! git -C "${root_dir}" diff --cached --quiet; then
    err "Index has staged changes; commit or unstage them before releasing"
    exit 1
  fi

  local -a exclude_specs=()
  local rel_path
  for rel_path in "${version_files[@]}"; do
    exclude_specs+=(":(exclude)${rel_path}")
  done
  if ! git -C "${root_dir}" diff --quiet -- . "${exclude_specs[@]}"; then
    err "Working tree has uncommitted changes outside version files"
    exit 1
  fi

  local branch
  branch="$(git -C "${root_dir}" symbolic-ref --quiet --short HEAD || true)"
  if [[ -z ${branch} ]]; then
    err "HEAD is detached; switch to a branch before releasing"
    exit 1
  fi

  if git -C "${root_dir}" rev-parse -q --verify "refs/tags/${tag}" >/dev/null 2>&1; then
    err "Tag already exists locally: ${tag}"
    exit 1
  fi

  local remote
  remote="$(git -C "${root_dir}" config --get "branch.${branch}.remote" || true)"
  if [[ -z ${remote} ]]; then
    remote="origin"
  fi
  if ! git -C "${root_dir}" remote get-url "${remote}" >/dev/null 2>&1; then
    err "Git remote not found: ${remote}"
    exit 1
  fi

  rewrite_toml_section_version "${root_dir}/Cargo.toml" "[workspace.package]" "${version}"
  rewrite_cargo_lock "${root_dir}/Cargo.lock" "${version}"
  rewrite_toml_section_version "${root_dir}/app/narra.toml" "[package]" "${version}"
  rewrite_toml_section_version "${root_dir}/sapling/narra.toml" "[package]" "${version}"
  rewrite_pattern_line \
    "${root_dir}/app/src/version.nra" \
    '^export const APP_VERSION: string = ".*"$' \
    "export const APP_VERSION: string = \"${version}\""
  rewrite_pattern_line \
    "${root_dir}/crates/plugin-js/prelude/package.json" \
    '^  "version": ".*",$' \
    "  \"version\": \"${version}\","
  rewrite_pattern_line \
    "${root_dir}/crates/plugin-js/prelude/src/runtime/compile.ts" \
    "^    appVersion: '.*',\$" \
    "    appVersion: '${version}',"

  if git -C "${root_dir}" diff --quiet HEAD -- "${version_files[@]}"; then
    err "Workspace is already at version ${version}"
    exit 1
  fi

  git -C "${root_dir}" add -- "${version_files[@]}"
  git -C "${root_dir}" commit -m "chore: release ${tag}"
  git -C "${root_dir}" tag -a "${tag}" -m "chore: release ${tag}"
  git -C "${root_dir}" push --atomic "${remote}" "${branch}" "refs/tags/${tag}"
}

main "$@"
