{
  description = "Kanon Feeds — the Basecamp mini-app over the kanon_relayer module (U2)";

  nixConfig = {
    extra-substituters = [ "https://cache.nix.logos.co/public" ];
    extra-trusted-public-keys = [ "public:l4HrXgL4nw246+LBh2SOJyhz64BoGegOYLheT/iIAPU=" ];
  };

  inputs = {
    # The builder kanon-module is built with, so the two agree on the host ABI.
    logos-module-builder.url = "github:logos-co/logos-module-builder/0.3.1";

    # The core module every read goes through. The input's name is the module's,
    # which is how mkLogosQmlModule finds a metadata.json dependency.
    kanon_relayer = {
      url = "path:../kanon-module";
      inputs.logos-module-builder.follows = "logos-module-builder";
    };

    # The host Logos ships, for M4-21's load test. Its latest stable release,
    # pinned rather than tracked: its design system is what the test checks the
    # view against. Only that test uses it, but it brings Basecamp's whole graph
    # into flake.lock, so a Basecamp bump is a six-figure lockfile diff that is
    # almost all noise.
    logos-basecamp.url = "github:logos-co/logos-basecamp/0.3.0";
  };

  outputs = inputs@{ logos-module-builder, logos-basecamp, ... }:
    let
      module = logos-module-builder.lib.mkLogosQmlModule {
        src = ./.;
        configFile = ./metadata.json;
        flakeInputs = inputs;
      };

      # M4-21: the dashboard loaded in Basecamp itself, not only in the builder's
      # logos-standalone-app. The two packages are installed into a throwaway
      # Basecamp user directory the way its package manager installs them, and
      # `tests/dashboard.mjs` runs against it with KANON_IN_BASECAMP=1, which
      # opens the app from Basecamp's sidebar before the same checks.
      #
      # Everything Basecamp-side comes from Basecamp's own pins: its nixpkgs (so
      # the offscreen Qt plugin is its Qt), its test framework, and its lgpm (so
      # the install layout is the one it reads). Linux only, as Basecamp's own
      # integration test is.
      system = "x86_64-linux";
      pkgs = import logos-basecamp.inputs.nixpkgs { inherit system; };
      basecamp = logos-basecamp.packages.${system}.app;
      mcp = logos-basecamp.inputs.logos-qt-mcp.packages.${system}.default;
      lgpm = logos-basecamp.inputs.logos-package-manager.packages.${system}.cli;
      relayerLgx = inputs.kanon_relayer.packages.${system}.lgx;
      appLgx = module.packages.${system}.lgx;

      basecampTest = pkgs.runCommand "kanon_ui-basecamp-test" {
        nativeBuildInputs = [ pkgs.coreutils pkgs.findutils pkgs.gnugrep pkgs.nodejs pkgs.qt6.qtbase pkgs.libGL pkgs.libglvnd lgpm ];
      } ''
        mkdir -p $out
        export LOGOS_USER_DIR="$PWD/app-data"
        mkdir -p "$LOGOS_USER_DIR/modules" "$LOGOS_USER_DIR/plugins"

        # The core module first, since the app declares it as a dependency.
        for lgx in ${relayerLgx} ${appLgx}; do
          file=$(find -L "$lgx" -name '*.lgx' | head -1)
          [ -n "$file" ] || { echo "no .lgx in $lgx" >&2; exit 1; }
          lgpm --modules-dir "$LOGOS_USER_DIR/modules" \
               --ui-plugins-dir "$LOGOS_USER_DIR/plugins" \
               --allow-unsigned install --file "$file"
        done
        lgpm --modules-dir "$LOGOS_USER_DIR/modules" \
             --ui-plugins-dir "$LOGOS_USER_DIR/plugins" list | tee $out/installed.txt

        export QT_QPA_PLATFORM=offscreen
        export QT_FORCE_STDERR_LOGGING=1
        export QT_PLUGIN_PATH="${pkgs.qt6.qtbase}/${pkgs.qt6.qtbase.qtPluginPrefix}"
        export LD_LIBRARY_PATH="${pkgs.libGL}/lib:${pkgs.libglvnd}/lib''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        export LOGOS_QT_MCP="${mcp}"
        export KANON_IN_BASECAMP=1

        export APP_LOG="$out/app.log"
        : > "$APP_LOG"
        cat > basecamp.sh <<WRAPPER
        #!${pkgs.bash}/bin/bash
        set -euo pipefail
        exec ${basecamp}/bin/LogosBasecamp "\$@" \
          > >(tee -a "$APP_LOG") 2> >(tee -a "$APP_LOG" >&2)
        WRAPPER
        chmod +x basecamp.sh

        timeout 300 node ${./tests/dashboard.mjs} --ci "$PWD/basecamp.sh" --verbose \
          2>&1 | tee $out/test.log
        # Anchored: "10 failed" contains "0 failed". @diogofriggo on #96.
        grep -qE '(^| )0 failed' $out/test.log

        # As Basecamp's own suite does: a QML expression that threw is a bug even
        # when every assertion passed. Over the whole log, not only lines naming
        # the dashboard: an error raised inside a Logos.* control through one of
        # its bindings names the control. Basecamp's own log carries none of these
        # on a clean run. "is not a type" is what a control missing from
        # Basecamp's design system produces.
        if grep -nE "(TypeError|ReferenceError|SyntaxError):|Unable to assign|is not a function|is not a type|Cannot read property" "$APP_LOG"; then
          echo "FAIL: the app logged QML script errors" >&2
          exit 1
        fi
      '';
    in
    module // {
      packages = module.packages // {
        ${system} = module.packages.${system} // { basecamp-test = basecampTest; };
      };
      checks = module.checks // {
        ${system} = (module.checks.${system} or { }) // { basecamp-test = basecampTest; };
      };
    };
}
