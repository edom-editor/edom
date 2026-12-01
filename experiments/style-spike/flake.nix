{
  description = "edom style spike: the root dev shell's Rust toolchain plus python3 for Stylo's build script";

  # Same nixpkgs pin as the root flake (flake.lock is a copy of the root's).
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = [
            pkgs.cargo
            pkgs.rustc
            # stylo's build.rs runs `python3` (or $PYTHON3) to generate the property code.
            pkgs.python3
          ];
          PYTHON3 = "${pkgs.python3}/bin/python3";
        };
      });
    };
}
