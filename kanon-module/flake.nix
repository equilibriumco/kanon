{
  description = "Kanon relayer — the RedStone push relayer as a Logos Core module";

  # Pre-built artefacts from Logos's public cache, for local builds as for CI.
  nixConfig = {
    extra-substituters = [ "https://cache.nix.logos.co/public" ];
    extra-trusted-public-keys = [ "public:l4HrXgL4nw246+LBh2SOJyhz64BoGegOYLheT/iIAPU=" ];
  };

  inputs = {
    logos-module-builder.url = "github:logos-co/logos-module-builder/0.3.1";

    # LEZ's source, for its `artifacts/` directory alone -- see `lezArtifacts`
    # below. Pinned to the same commit `rust-lib/Cargo.lock` resolves `lee` to,
    # and the flake refuses to evaluate if the two ever disagree.
    # The host the module is checked in (`nix run ./kanon-module#host-check`):
    # Logos Core's headless daemon and its package manager, at the revisions the
    # check was first run against.
    logoscore-cli.url = "github:logos-co/logos-logoscore-cli/6a0a2f4e96aa078a0a30080595075bcf46fb9a5d";
    lgpm.url = "github:logos-co/logos-package-manager/d3af2972f51d9c542537d80d60ad8d20282ddcd1";

    lez-src = {
      url = "github:logos-blockchain/logos-execution-zone/47eba256479f6f785acbd138834340703cd03401";
      flake = false;
    };
  };

  outputs = inputs@{ self, logos-module-builder, lez-src, logoscore-cli, lgpm, ... }:
    let
      nixpkgs = logos-module-builder.inputs.nixpkgs;
      lib = nixpkgs.lib;
      systems = [ "aarch64-darwin" "x86_64-darwin" "aarch64-linux" "x86_64-linux" ];
      forAllSystems = fn: lib.genAttrs systems fn;

      # The repository this module lives in, minus what the module build has no
      # use for. Built as `nix build ./kanon-module` from inside the git
      # checkout, nix treats this flake as the whole repository with `dir` set,
      # so `../.` is the repository root -- tracked files only.
      #
      # Excluded: this directory (it would copy itself), and the workspaces the
      # relayer never reaches. Everything the root workspace lists as a member
      # stays, because `kanon-sdk` inherits dependencies from the root manifest
      # and cargo loads every member's manifest to resolve that.
      repo = lib.cleanSourceWith {
        src = ../.;
        filter = path: _type:
          let rel = lib.removePrefix (toString ../. + "/") (toString path);
          in !(lib.any (dir: rel == dir || lib.hasPrefix "${dir}/" rel)
                 [ "kanon-module" "kanon-app" "e2e" "m0" "kanon-cli" "target" ]);
      };

      # What the builder is given as `src`.
      #
      # The builder copies only the crate directory (`codegen.rust.crate`) into
      # its build, next to the SDK source, so a path dependency that leaves that
      # directory does not exist in the sandbox. `kanon-relayer` is exactly such
      # a dependency. So the crate directory handed over carries a copy of the
      # repository inside it, at `rust-lib/repo/`, and the manifest's `../../`
      # paths are rewritten to point there.
      #
      # Locally nothing is rewritten: `rust-lib/Cargo.toml` keeps its ordinary
      # relative paths and bare `cargo` works against the real checkout. Path
      # dependencies carry no path in `Cargo.lock`, so one lockfile serves both.
      assembled = system:
        let pkgs = import nixpkgs { inherit system; };
        in pkgs.runCommand "kanon-relayer-module-src" {} ''
          cp -r ${./.} $out
          chmod -R u+w $out
          cp -r ${repo} $out/rust-lib/repo
          chmod -R u+w $out/rust-lib/repo
          sed -i 's|path = "\.\./\.\./|path = "repo/|g' $out/rust-lib/Cargo.toml
          if grep -q 'path = "\.\./\.\./' $out/rust-lib/Cargo.toml; then
            echo "a ../../ path survived the rewrite" >&2; exit 1
          fi
        '';

      # `lee`'s build script, through LEZ's `build_utils`, reads
      # `CARGO_MANIFEST_DIR/../artifacts/` -- a directory *beside* the crate in
      # LEZ's own checkout. Nix vendors each git-dependency crate as a directory
      # of its own, so that sibling never arrives, and the path is hardcoded with
      # no override. It resolves to `cargo-vendor-dir/artifacts/`, which is
      # where this puts it.
      #
      # Through `rustEnv` because that is the one hook the builder forwards into
      # its Rust derivation, and in nixpkgs a phase hook such as `preBuild` is an
      # environment variable like any other. It runs after the vendor directory
      # is copied into the build and before cargo runs a build script.
      lezRev =
        let
          lock = builtins.fromTOML (builtins.readFile ./rust-lib/Cargo.lock);
          lee = lib.findFirst (p: p.name == "lee") (throw "lee is not in rust-lib/Cargo.lock") lock.package;
        in lib.last (lib.splitString "#" lee.source);
      lezArtifacts =
        assert lib.assertMsg (lezRev == lez-src.rev) ''
          lez-src is pinned to ${lez-src.rev} but rust-lib/Cargo.lock resolves lee to
          ${lezRev}. Move the flake input to the lockfile's commit, or the artifacts
          lee is built with would not be the ones it was written against.
        '';
        "${lez-src}/artifacts";

      module = system:
        logos-module-builder.lib.mkLogosModule {
          src = assembled system;
          configFile = ./metadata.json;
          flakeInputs = inputs;
          rustEnv = {
            preBuild = ''
              chmod u+w "$NIX_BUILD_TOP/cargo-vendor-dir"
              cp -r ${lezArtifacts} "$NIX_BUILD_TOP/cargo-vendor-dir/artifacts"
            '';
          };
        };
    in
    {
      packages = forAllSystems (system:
        let m = (module system).packages.${system};
        in m // { kanon_relayer = m.default; });

      # `nix run ./kanon-module#generate` materialises the two gitignored inputs
      # `rust-lib/` references, so bare `cargo build/test/clippy` works there:
      # the provider scaffold `logos-lidl-gen` emits from the contract, and the
      # SDK source at the same revision the generator came from.
      apps = forAllSystems (system:
        let
          pkgs = import nixpkgs { inherit system; };
          lidlGen = logos-module-builder.inputs.logos-rust-sdk.packages.${system}.lidl-gen;
          sdkSrc = logos-module-builder.packages.${system}.rust-sdk-src;
          generate = pkgs.writeShellApplication {
            name = "kanon-relayer-module-generate";
            runtimeInputs = [ lidlGen pkgs.git ];
            text = ''
              root="$(git rev-parse --show-toplevel)/kanon-module"
              mkdir -p "$root/rust-lib/generated"
              logos-lidl-gen "$root/rust-lib/kanon_relayer.lidl" --provider \
                -o "$root/rust-lib/generated/provider_gen.rs"
              rm -rf "''${root:?}/logos-rust-sdk-src"
              cp -RL "${sdkSrc}" "$root/logos-rust-sdk-src"
              chmod -R u+w "$root/logos-rust-sdk-src"
              echo "done: bare cargo now works in kanon-module/rust-lib/"
            '';
          };
          # The module as a host meets it: the `.lgx` this flake builds, installed
          # by `lgpm`, loaded into a headless `logoscore`, and driven through
          # `logoscore call` -- start, watch, stop, and the daemon shut down with
          # the relayer still in it. `host-check.sh` says what each step proves.
          hostCheck = pkgs.writeShellApplication {
            name = "kanon-relayer-host-check";
            runtimeInputs = [
              logoscore-cli.packages.${system}.cli
              lgpm.packages.${system}.cli
              pkgs.python3
              pkgs.coreutils
              pkgs.strace
            ];
            text = ''
              export KANON_LGX="${self.packages.${system}.lgx}"
              exec bash ${./host-check.sh} "$@"
            '';
          };
        in {
          generate = { type = "app"; program = "${generate}/bin/kanon-relayer-module-generate"; };
          host-check = { type = "app"; program = "${hostCheck}/bin/kanon-relayer-host-check"; };
        });
    };
}
