{
  description = "edom experiment G: Racket CS embedded in a Rust process";

  # Same input as the root flake; flake.lock here is a copy of the root lock so both
  # shells see the same Racket and Rust.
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
            pkgs.racket
          ];
          # libracketcs.a leaves these undefined: LZ4*, gz*, setupterm/tputs/cur_term, iconv*.
          buildInputs = [
            pkgs.lz4
            pkgs.zlib
            pkgs.ncurses
            pkgs.libiconv
          ];
          # build.rs reads this to find libracketcs.a, the headers and the boot files.
          RACKET_PREFIX = "${pkgs.racket}";
        };
      });
    };
}
