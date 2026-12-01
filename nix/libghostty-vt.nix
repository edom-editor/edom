# libghostty-vt: Ghostty's terminal-state library (MIT), built from the signed release
# tarballs. See docs/design/decisions/terminal.md (TERM-0004) for why it is built here and not
# taken from nixpkgs (which, at the pinned revision, has a snapshot from before 1.0).
#
# The build is offline: the second tarball holds the Zig packages the first needs, and
# `--system` makes Zig use them and nothing else. Checksums are those of the release's
# signed `SHA256SUMS`.
{
  lib,
  stdenv,
  fetchurl,
  zig_0_17,
  cctools,
  xcbuild,
}:
stdenv.mkDerivation (finalAttrs: {
  pname = "libghostty-vt";
  version = "1.0.1";

  src = fetchurl {
    url = "https://release.files.ghostty.org/libghostty-vt/${finalAttrs.version}/libghostty-vt-${finalAttrs.version}.tar.gz";
    sha256 = "333dfce97641ef9b536bb9e08907ad86abaaada50e8f7417b70d9284adef37aa";
  };
  zigDeps = fetchurl {
    url = "https://release.files.ghostty.org/libghostty-vt/${finalAttrs.version}/libghostty-vt-${finalAttrs.version}-deps.tar.gz";
    sha256 = "91a4e10960a52bf5bf4b15aa2a2cddaff8a89d6cd903d3055bda4fd17de3356d";
  };

  strictDeps = true;
  nativeBuildInputs = [
    zig_0_17
  ]
  ++ lib.optionals stdenv.hostPlatform.isDarwin [
    cctools
    xcbuild
  ];

  # The build scripts name a few tools by absolute path (the same patch nixpkgs applies).
  postPatch = lib.optionalString stdenv.hostPlatform.isDarwin ''
    substituteInPlace src/build/LibtoolStep.zig \
      --replace-fail /bin/cp cp \
      --replace-fail /usr/bin/ranlib ranlib
    substituteInPlace src/build/GhosttyLibVt.zig \
      --replace-fail /bin/ln ln
    substituteInPlace pkg/apple-sdk/native_link.zig \
      --replace-fail /usr/bin/xcrun xcrun
  '';

  dontConfigure = true;
  dontInstall = true;

  # `zig build` installs as it builds. The cache must be a new, empty directory
  # (PACKAGING-LIBGHOSTTY.md).
  #
  # Optimize mode: ReleaseSafe, not ReleaseFast (spec/platform/terminals.md#R176, D42;
  # SEC-0176 in docs/design/decisions/security.md). The library parses, in edom's own
  # process, every byte a terminal's program writes and every snapshot a host's daemon
  # sends: with Zig's runtime safety checks on, an out-of-bounds index, an integer overflow
  # or an unreachable branch that hostile output reaches stops the process instead of
  # corrupting its memory.
  buildPhase = ''
    runHook preBuild
    tar -xzf "$zigDeps" -C "$TMPDIR"
    export ZIG_GLOBAL_CACHE_DIR="$TMPDIR/zig-global-cache"
    export ZIG_LOCAL_CACHE_DIR="$TMPDIR/zig-local-cache"
    zig build \
      --prefix "$out" \
      --system "$TMPDIR/libghostty-vt-${finalAttrs.version}-deps" \
      -Doptimize=ReleaseSafe \
      -Dcpu=baseline
    runHook postBuild
  '';

  meta = {
    description = "Terminal emulation library extracted from Ghostty";
    homepage = "https://ghostty.org";
    license = lib.licenses.mit;
    platforms = zig_0_17.meta.platforms;
  };
})
