{
  inputs,
  lib,
  pkgs,
  ...
}: let
  inherit (inputs.nur-packages.packages.${pkgs.stdenv.hostPlatform.system}) narra;
in {
  overlays = [inputs.js-toolchain-overlay.overlays.default];

  # Use Xcode's SDK (27.2) so Liquid Glass APIs are available
  apple.sdk = null;

  languages = {
    nix.enable = true;
    shell.enable = true;

    rust = {
      enable = true;
      channel = "nightly";
      targets = ["wasm32-unknown-unknown"];
      lsp.enable = true;
    };

    javascript = {
      enable = true;
      package = pkgs.node-bin.lts;
      pnpm = {
        enable = true;
        package = lib.defaultTo pkgs.pnpm-bin.latest (pkgs.pnpm-bin.fromProject ./crates/plugin-js/prelude);
      };
      lsp.enable = false;
    };
    typescript = {
      enable = true;
      lsp.enable = false;
    };
  };

  packages = with pkgs;
    [
      alejandra
      clang-tools
      deadnix
      narra
      oxfmt
      oxlint
      shellcheck
      shfmt
      statix
      stdenv.cc
    ]
    ++ lib.optionals pkgs.stdenv.hostPlatform.isDarwin [pkgs.create-dmg];

  git-hooks.hooks = {
    alejandra.enable = true;
    statix.enable = true;
    deadnix.enable = true;
    shellcheck = {
      enable = true;
      args = ["-o" "all"];
    };
    shfmt = {
      enable = true;
      args = ["-i" "2" "-ci" "-bn"];
    };
    rustfmt.enable = true;
    clippy.enable = true;
    narrac-fmt = {
      enable = true;
      entry = "narrac fmt --check";
      files = "\\.nra$";
      pass_filenames = false;
    };
  };

  scripts = {
    build-core.exec = "cargo build --release -p unimusic-core";
    build-plugins.exec = "cargo build --release -p archive-org --target wasm32-unknown-unknown";
    build-app.exec = ''bash "$DEVENV_ROOT/scripts/build-app.sh" "$@"'';
    build-dmg.exec = ''
      set -euo pipefail
      build-app
      bash "$DEVENV_ROOT/scripts/dmg.sh"
    '';
    lint-all.exec = ''bash "$DEVENV_ROOT/scripts/lint-all.sh" "$@"'';
    release.exec = ''bash "$DEVENV_ROOT/scripts/release.sh" "$@"'';
    test-all.exec = ''
      set -euo pipefail
      build-core
      build-plugins
      cargo test --workspace --exclude archive-org
      CC="$DEVENV_ROOT/scripts/cc" narrac test "$DEVENV_ROOT/sapling"
      CC="$DEVENV_ROOT/scripts/cc" narrac test "$DEVENV_ROOT/app"
      CC="$DEVENV_ROOT/scripts/cc" narrac check "$DEVENV_ROOT/sapling/examples/demo"
      CC="$DEVENV_ROOT/scripts/cc" narrac test "$DEVENV_ROOT/sapling/examples/gallery"
      NARRA_CHECK_LEAKS=1 CC="$DEVENV_ROOT/scripts/cc" narrac test "$DEVENV_ROOT/sapling"
    '';
  };

  files = let
    mcpServers.devenv = {
      command = "devenv";
      args = ["mcp"];
    };
    narraSkillFiles = dir: {
      "${dir}/SKILL.md".source = "${narra.src}/skills/narra/SKILL.md";
      "${dir}/guide".source = "${narra.src}/docs/guide";
      "${dir}/std".source = "${narra.src}/docs/reference/std";
    };
  in
    {
      ".mcp.json".json = {inherit mcpServers;};
      ".agents/plugins/devenv/plugin.json".json.name = "devenv";
      ".agents/plugins/devenv/mcp_config.json".json = {inherit mcpServers;};
    }
    // narraSkillFiles ".agents/skills/narra"
    // narraSkillFiles ".claude/skills/narra";

  enterTest = ''
    narrac --version
    cc --version
    rustc --version
    cargo --version
    rustfmt --version
    clippy-driver --version
    rust-analyzer --version
    node --version
    pnpm --version
    tsc --version
    oxlint --version
    oxfmt --version
    clang-format --version
    clang-tidy --version
    shellcheck --version
    shfmt --version
    alejandra --version
    statix list > /dev/null
    deadnix --version
    xcrun --show-sdk-version
  '';
}
