# Tessera, built from this repository.
#
# winit and wgpu load the windowing and graphics libraries (Wayland,
# X11, xkbcommon, Vulkan, GL) with dlopen at runtime, so they are not
# linked and cannot be found by RPATH patching; they go on
# LD_LIBRARY_PATH through the wrapper instead.
{
  lib,
  rustPlatform,
  makeWrapper,
  makeDesktopItem,
  copyDesktopItems,
  wayland,
  libxkbcommon,
  vulkan-loader,
  libGL,
  libx11,
  libxcursor,
  libxi,
  libxrandr,
  libxcb,
}:
let
  runtimeLibs = [
    wayland
    libxkbcommon
    vulkan-loader
    libGL
    libx11
    libxcursor
    libxi
    libxrandr
    libxcb
  ];
in
rustPlatform.buildRustPackage {
  pname = "tessera";
  version = "0.1.0";

  src = lib.cleanSourceWith {
    src = ./.;
    filter = path: type:
      let name = baseNameOf path;
      in lib.cleanSourceFilter path type && name != "target" && name != "flake.lock" && name != "result";
  };
  cargoLock.lockFile = ./Cargo.lock;

  # The workspace holds the core library and the app; the library is
  # built as its dependency.
  cargoBuildFlags = [ "--package" "tessera" ];
  # Tests are headless (egui runs without a window), so they run in the sandbox.
  cargoTestFlags = [ "--workspace" ];

  nativeBuildInputs = [ makeWrapper copyDesktopItems ];

  desktopItems = [
    (makeDesktopItem {
      name = "tessera";
      desktopName = "Tessera";
      comment = "Local-first block notes and databases";
      exec = "tessera";
      icon = "tessera";
      categories = [ "Office" "Utility" ];
      startupWMClass = "tessera";
    })
  ];

  postInstall = ''
    install -Dm644 packaging/tessera.svg $out/share/icons/hicolor/scalable/apps/tessera.svg
    wrapProgram $out/bin/tessera --prefix LD_LIBRARY_PATH : ${lib.makeLibraryPath runtimeLibs}
  '';

  meta = {
    description = "Local-first block notes and databases";
    platforms = [ "x86_64-linux" "aarch64-linux" ];
    mainProgram = "tessera";
  };
}
