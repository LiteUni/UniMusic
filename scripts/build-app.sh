#!/usr/bin/env bash
# Build unimusic-core, compile the Narra app binary, and assemble UniMusic.app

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

main() {
  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  cargo build --release --manifest-path "${root_dir}/Cargo.toml" -p unimusic-core
  mkdir -p "${root_dir}/build"
  CC="${root_dir}/scripts/cc" narrac build -release -o "${root_dir}/build/UniMusic" "${root_dir}/app"
  bash "${root_dir}/scripts/bundle.sh"
}

main "$@"
