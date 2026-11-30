
{
  description = "capsulad Rust development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/release-26.11";
  };

  outputs = { self, nixpkgs }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          rustup
          cargo-zigbuild
          zig
          android-tools
          git
          just
        ];

        shellHook = ''
          echo "capsulad Rust development environment"
          echo "Host: $(uname -m)"
          echo "Rust: $(rustc --version 2>/dev/null || echo 'rustup-managed')"
        '';
      };
    };
}
