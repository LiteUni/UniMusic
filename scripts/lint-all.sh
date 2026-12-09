#!/usr/bin/env bash
# Run strict formatting, static analysis, and type checks across all workspace languages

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

lint_nix() {
  local root_dir="$1"
  alejandra --check "${root_dir}/devenv.nix"
  statix check "${root_dir}/devenv.nix"
  deadnix --fail "${root_dir}/devenv.nix"
}

lint_shell() {
  local root_dir="$1"
  shellcheck -o all "${root_dir}"/scripts/*
  shfmt -i 2 -ci -bn -d "${root_dir}"/scripts/*
}

lint_prelude() {
  local prelude_dir="$1/crates/plugin-js/prelude"
  pnpm --dir "${prelude_dir}" install --frozen-lockfile
  pnpm --dir "${prelude_dir}" format:check
  pnpm --dir "${prelude_dir}" lint
  pnpm --dir "${prelude_dir}" typecheck
}

lint_objc() {
  local root_dir="$1"
  local sdk
  sdk="$(xcrun --show-sdk-path)"
  readonly sdk

  find "${root_dir}/sapling" "${root_dir}/app/native" -type f \( -name '*.h' -o -name '*.m' \) -print0 \
    | xargs -0 clang-format --dry-run --Werror

  local dir
  local file
  for dir in "${root_dir}/sapling/native" "${root_dir}/app/native"; do
    for file in "${dir}"/*.m; do
      clang-tidy --quiet "${file}" -- \
        -x objective-c -fobjc-arc -mmacosx-version-min=26.0 \
        -isysroot "${sdk}" -I"${root_dir}/sapling/include" -I"${dir}"
    done
  done
}

lint_rust() {
  local root_dir="$1"
  (
    cd -- "${root_dir}"
    cargo fmt --all -- --check
    cargo check --workspace --all-targets
    cargo check --target wasm32-unknown-unknown -p plugin-wasm-pdk -p archive-org
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy --target wasm32-unknown-unknown -p plugin-wasm-pdk -p archive-org -- -D warnings
  )
  rust-analyzer diagnostics "${root_dir}"
  rust-analyzer unresolved-references "${root_dir}"
}

lint_narra() {
  local root_dir="$1"
  narrac fmt --check "${root_dir}"
  CC="${root_dir}/scripts/cc" narrac check --all-targets "${root_dir}"
}

main() {
  local root_dir
  root_dir="$(resolve_root)"
  readonly root_dir

  lint_nix "${root_dir}"
  lint_shell "${root_dir}"
  lint_prelude "${root_dir}"
  lint_objc "${root_dir}"
  lint_rust "${root_dir}"
  lint_narra "${root_dir}"
}

main "$@"
