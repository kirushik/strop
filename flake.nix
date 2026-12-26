{
  # Two things. The development shell: the pinned compiler, the system
  # libraries gpui builds and dlopens against, and the tools the rig, the
  # supply-chain job and the packaging checks call. And Strop itself, for
  # NixOS: `nix run github:kirushik/strop/stable`, a branch that is moved
  # to each release once it is published. Both read the compiler from
  # rust-toolchain.toml, so a Nix user and a rustup user compile the same
  # tree with the same compiler. Linux only: the macOS and Windows builds
  # are CI's (docs/releasing.md), and nothing here would help them.
  description = "Strop, a writing app whose AI diagnoses and never writes";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    { self, nixpkgs, rust-overlay, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      # gpui dlopens these at run time rather than linking them, so being
      # in buildInputs is not enough: the loader has to be told where they
      # are, by LD_LIBRARY_PATH in the shell and by the binary's own
      # RUNPATH in the package.
      runtimeLibsFor =
        pkgs: with pkgs; [
          vulkan-loader
          libGL
          wayland
          libxkbcommon
          libx11
          libxcursor
          libxi
          libxrandr
          libxcb
        ];
      # The Zed Linux build requirements, as ci.yml's apt list.
      buildLibsFor =
        pkgs:
        runtimeLibsFor pkgs
        ++ (with pkgs; [
          alsa-lib
          fontconfig
          freetype
          libgbm
          libxext
          openssl
          zlib
        ]);
    in
    {
      packages = forAllSystems (
        pkgs:
        let
          inherit (pkgs) lib;
          rustBin = rust-overlay.lib.mkRustBin { } pkgs;
          pin = (lib.importTOML ./rust-toolchain.toml).toolchain;
          rust = rustBin.fromRustupToolchain (
            pin
            // {
              profile = "minimal";
              components = [ ];
            }
          );
          rustPlatform = pkgs.makeRustPlatform {
            cargo = rust;
            rustc = rust;
          };
        in
        {
          default = rustPlatform.buildRustPackage {
            pname = "strop";
            version = (lib.importTOML ./Cargo.toml).workspace.package.version;

            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./COPYING
                ./NOTICE
                ./assets
                ./crates
                ./minisign.pub
                ./packaging/linux
                ./script/stage-runtime-assets.sh
                ./xtask
              ];
            };
            cargoLock.lockFile = ./Cargo.lock;

            nativeBuildInputs = with pkgs; [
              pkg-config
              makeWrapper
            ];
            buildInputs = buildLibsFor pkgs;

            # What the other channels ship: the dist profile, and a stamp
            # that keeps the updater from ever touching the store.
            buildType = "dist";
            cargoBuildFlags = [
              "-p"
              "strop-app"
            ];
            env.STROP_DIST_CHANNEL = "nix";
            # build.rs asks git, and there is no repository in here.
            env.STROP_GIT_HASH = self.shortRev or self.dirtyShortRev or "unknown";
            # The tests are ci.yml's, on the same commit.
            doCheck = false;

            postBuild = ''
              cargo run --offline -p xtask -- icons
            '';

            # The layout of release.yml's Flathub tarball: paths::asset_file
            # looks in ../share/strop/assets from the binary.
            postInstall = ''
              bash script/stage-runtime-assets.sh $out/share/strop/assets
              install -Dm644 -t $out/share/applications packaging/linux/cc.pimenov.strop.desktop
              install -Dm644 -t $out/share/metainfo packaging/linux/cc.pimenov.strop.metainfo.xml
              install -Dm644 -t $out/share/mime/packages packaging/linux/cc.pimenov.strop.mime.xml
              install -Dm644 -t $out/share/doc/strop COPYING NOTICE
              mkdir -p $out/share/icons
              cp -r packaging/generated/hicolor $out/share/icons/
            '';

            # RUNPATH rather than LD_LIBRARY_PATH, which every program Strop
            # opens (a browser, a file manager) would inherit. Those come
            # from the writer's own PATH first; ours are the fallback.
            postFixup = ''
              patchelf --add-rpath ${lib.makeLibraryPath (runtimeLibsFor pkgs)} $out/bin/strop
              wrapProgram $out/bin/strop --suffix PATH : ${
                lib.makeBinPath [
                  pkgs.xdg-utils
                  pkgs.glib
                ]
              }
            '';

            nativeInstallCheckInputs = [ pkgs.versionCheckHook ];
            doInstallCheck = true;

            meta = {
              description = "Writing app whose AI diagnoses and never writes";
              homepage = "https://github.com/kirushik/strop";
              license = lib.licenses.gpl3Plus;
              mainProgram = "strop";
              platforms = systems;
            };
          };
        }
      );

      devShells = forAllSystems (
        pkgs:
        let
          inherit (pkgs) lib;
          rustBin = rust-overlay.lib.mkRustBin { } pkgs;

          # rust-toolchain.toml stays the one place the version lives (CI and
          # rustup read it too); the shell only adds what an editor wants on
          # top of the components it names. The minimal profile leaves
          # rustfmt out on purpose: the tree is hand-formatted (AGENTS.md),
          # and a formatter on PATH is one format-on-save away from
          # reflowing it.
          pin = (lib.importTOML ./rust-toolchain.toml).toolchain;
          rustToolchain = rustBin.fromRustupToolchain (
            pin
            // {
              profile = "minimal";
              components = (pin.components or [ ]) ++ [
                "rust-src"
                "rust-analyzer"
              ];
            }
          );

          # The attribution check diffs cargo-about's output byte-for-byte
          # against assets/third-party-licenses.txt, so it must be the exact
          # version ci.yml installs (0.9.1), not whatever nixpkgs carries.
          # Bump the two together.
          cargo-about = pkgs.cargo-about.overrideAttrs (
            final: old: {
              version = "0.9.1";
              src = pkgs.fetchFromGitHub {
                owner = "EmbarkStudios";
                repo = "cargo-about";
                tag = final.version;
                hash = "sha256-mZyfECnlpYom/XI445DOeUAthqK3HKC+QkkK+5gf0/E=";
              };
              cargoDeps = pkgs.rustPlatform.fetchCargoVendor {
                inherit (final) src;
                name = "${final.pname}-${final.version}";
                hash = "sha256-//t3ASNljC4rosk5oOmcJy8PZKRYjlQ0euzzAmfiSPQ=";
              };
            }
          );

        in
        {
          default = pkgs.mkShell {
            name = "strop";

            nativeBuildInputs = with pkgs; [
              rustToolchain
              pkg-config
            ];

            buildInputs = buildLibsFor pkgs;

            packages = with pkgs; [
              # Supply chain — ci.yml's `deny` job.
              cargo-deny
              cargo-about
              # The visual rig: headless sway, screenshots, pixel diffs
              # (scripts/wrun.sh, wshot.sh, rig-check.sh).
              sway
              grim
              imagemagick
              jq
              # Packaging checks — ci.yml's `packaging` job.
              appstream
              desktop-file-utils
              (python3.withPackages (ps: [ ps.pyyaml ]))
              # Release signing (script/release-sign.sh). 2.x, for the
              # post-quantum key; nixos-26.05 stays on 0.12. Plain
              # `minisign` again once the channel has it.
              (minisign.overrideAttrs (final: _: {
                version = "2.0.1";
                src = fetchFromGitHub {
                  owner = "jedisct1";
                  repo = "minisign";
                  tag = final.version;
                  hash = "sha256-0QenZ45LXv8Y1Bct9tTgAblsFHpohS8855Y7Ose45lU=";
                };
              }))
            ];

            LD_LIBRARY_PATH = lib.makeLibraryPath (runtimeLibsFor pkgs);

            # `nix develop` replaces the variables the shell's own build
            # sets and passes every other one through from the calling
            # environment. A buildFHSEnv's /etc/profile (the Claude
            # desktop app runs inside one) exports
            # NIX_CFLAGS_LINK="-L/usr/lib -L/usr/lib32", which this shell
            # never sets, so the cc wrapper would hand that to every link:
            # libc and libm resolve from the FHS glibc instead of the
            # wrapper's, the binary takes symbol versions its own loader
            # lacks, and it fails at start-up once the two glibcs part.
            # Owning the variable, empty, keeps the link inside the shell.
            NIX_CFLAGS_LINK = "";
          };
        }
      );
    };
}
