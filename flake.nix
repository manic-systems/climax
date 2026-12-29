{
  description = "climax CLI/TUI workspace";

  # `tack init` populates ./.tack with your pins
  outputs =
    { self, ... }@args:
    let
      inputs = (import ./.tack) { overrides = args.tackOverrides or { }; };
      inherit (inputs) fenix nixpkgs;
      perSystem =
        f:
        nixpkgs.lib.genAttrs
          [
            "x86_64-linux"
            "aarch64-linux"
            "aarch64-darwin"
          ]
          (
            system:
            let
              pkgs = nixpkgs.legacyPackages.${system} or (import nixpkgs { inherit system; });
              # The workspace rustfmt config uses unstable options; keep only
              # rustfmt on nightly and leave the compiler/tooling on nixpkgs.
              nightlyRustfmt = fenix.packages.${system}.latest.rustfmt or pkgs.rustfmt;
            in
            f { inherit system pkgs nightlyRustfmt; }
          );
    in
    {
      checks = perSystem (
        { system, pkgs, ... }:
        let
          cargoCheck =
            name: buildPhase:
            pkgs.stdenv.mkDerivation {
              name = "climax-${name}";
              src = self;
              cargoDeps = pkgs.rustPlatform.importCargoLock { lockFile = ./Cargo.lock; };
              nativeBuildInputs = with pkgs; [
                rustPlatform.cargoSetupHook
                cargo
                rustc
                clippy
              ];
              inherit buildPhase;
              installPhase = "touch $out";
            };
        in
        {
          fmt =
            pkgs.runCommand "climax-fmt"
              {
                nativeBuildInputs = self.devShells.${system}.fmt.nativeBuildInputs;
              }
              ''
                cd ${self}
                cargo fmt --all --check && taplo fmt --check && find . -name '*.nix' -exec nixfmt --check {} +
                touch $out
              '';
          clippy = cargoCheck "clippy" "cargo clippy --offline --locked --workspace --all-targets --all-features -- -D warnings";
          test = cargoCheck "test" "cargo test --offline --locked --workspace --all-features";
        }
      );

      devShells = perSystem (
        { pkgs, nightlyRustfmt, ... }:
        {
          default = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              clippy
              nixfmt
              rustc
              rust-analyzer
              nightlyRustfmt
              taplo
            ];
            env.RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          };

          # `nix develop .#fmt` formats the workspace and exits.
          fmt = pkgs.mkShellNoCC {
            packages = [
              pkgs.cargo
              pkgs.nixfmt
              nightlyRustfmt
              pkgs.taplo
            ];
            shellHook = ''
              cargo fmt --all
              taplo fmt
              find . -name '*.nix' -not -path './target/*' -exec nixfmt {} +
              exit
            '';
          };
        }
      );
    };
}
