# 4. A .deb built in a container, and a PKGBUILD for the checkout

Date: 2026-12-12

## Context

patchbay should install on Ubuntu and Arch and appear in the application
launcher. The developer's machine runs Arch, so a `.deb` built there would link
against libraries newer than Ubuntu's.

## Decision

- `packaging/deb/build.sh` builds the `.deb` with `cargo-deb` inside an Ubuntu
  26.04 container, because the GTK bindings ask for GTK 4.16 and libadwaita 1.6
  at build time. The result also installs and opens on 24.04: the library
  versions it depends on are worked out from the symbols it uses.
- `packaging/arch/PKGBUILD` builds the checkout it sits in, so no release
  tarball or published package is needed.
- The launcher entry is named after the application id, so that desktops match
  the window to it.

## Consequences

- Building the `.deb` needs Docker.
- Using a newer GTK or libadwaita function would end 24.04 support. Nothing
  checks this automatically; the `Depends` line of the built package shows it.
- The file list is written twice, in `Cargo.toml` and in the `PKGBUILD`.
