#!/usr/bin/env bash
# Decide what a push to main should do for the narrac changeset workflow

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

read_package_field() {
  local file="$1"
  local field="$2"

  awk -v key="${field}" '
    /^\[/ { in_pkg = ($0 == "[package]") }
    in_pkg && $0 ~ "^" key " = \".*\"$" {
      sub("^" key " = \"", "")
      sub(/"$/, "")
      print
      exit 0
    }
  ' "${file}"
}

emit() {
  local line="$1"
  printf '%s\n' "${line}"
  if [[ -n ${GITHUB_OUTPUT:-} ]]; then
    printf '%s\n' "${line}" >>"${GITHUB_OUTPUT}"
  fi
}

main() {
  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  local mode="none"
  local app_version=""
  local app_tag=""

  local manifest
  for manifest in "${root_dir}/sapling/narra.toml" "${root_dir}/app/narra.toml"; do
    local name
    local version
    name="$(read_package_field "${manifest}" "name")"
    version="$(read_package_field "${manifest}" "version")"
    if [[ -z ${name} || -z ${version} ]]; then
      continue
    fi
    if ! git -C "${root_dir}" rev-parse -q --verify "refs/tags/${name}/v${version}" >/dev/null 2>&1 \
      && ! git -C "${root_dir}" rev-parse -q --verify "refs/tags/v${version}" >/dev/null 2>&1; then
      mode="publish"
      if [[ ${name} == "app" ]]; then
        app_version="${version}"
        app_tag="app/v${version}"
      fi
    fi
  done

  if [[ ${mode} == "none" && -d ${root_dir}/.changeset ]]; then
    local file
    for file in "${root_dir}"/.changeset/*.md; do
      [[ -f ${file} ]] || continue
      [[ ${file##*/} == "README.md" ]] && continue
      mode="version"
      break
    done
  fi

  emit "mode=${mode}"
  emit "app-version=${app_version}"
  emit "app-tag=${app_tag}"
}

main "$@"
