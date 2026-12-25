# Everything needed to build the suite on NixOS (or any Linux with Nix):
#
#   nix-shell
#   cargo xwin build --release
#
# The unit tests are Windows programs, so running them needs Wine (a large download):
#
#   nix-shell --arg withWine true
#   cargo xwin test --lib
{
  pkgs ? import <nixpkgs> { },
  withWine ? false,
}:

pkgs.mkShell {
  packages =
    with pkgs;
    [
      rustup # installs the toolchain rust-toolchain.toml names, on the first cargo command
      cargo-xwin # downloads the Windows SDK and CRT into ~/.cache, on the first build
      # Unwrapped: Nix's wrapper adds Linux flags and paths, and these target Windows.
      llvmPackages.clang-unwrapped # clang-cl
      llvmPackages.lld # lld-link
      llvmPackages.llvm # llvm-lib; llvm-objdump, to check the DLL's imports
      git # src/build.rs puts the commit in the version
    ]
    ++ lib.optional withWine wineWow64Packages.stable;
  # Build scripts run on Linux and link with `cc`, which mkShell's stdenv has.

  env = pkgs.lib.optionalAttrs withWine {
    CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER = "wine";
    WINEDEBUG = "-all";
  };
}
