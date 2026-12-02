{
  description = "Tessera: local-first block notes and databases";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${s});
    in {
      packages = forAll (pkgs: rec {
        tessera = pkgs.callPackage ./package.nix { };
        default = tessera;
      });

      # `overlays.default` lets a home-manager or NixOS config add
      # `pkgs.tessera` with `nixpkgs.overlays = [ tessera.overlays.default ]`.
      overlays.default = final: _prev: { tessera = final.callPackage ./package.nix { }; };

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = [ pkgs.cargo pkgs.rustc pkgs.rust-analyzer pkgs.clippy ];
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [
            pkgs.wayland pkgs.libxkbcommon pkgs.vulkan-loader pkgs.libGL
            pkgs.libx11 pkgs.libxcursor pkgs.libxi pkgs.libxrandr pkgs.libxcb
          ];
        };
      });
    };
}
