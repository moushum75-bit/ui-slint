TES FREQUENCY ANALYZER — RASPBERRY PI 3 B+

This archive contains the Rust/Slint source project and executable build scripts.
A precompiled Raspberry Pi executable is not included because the build must target
64-bit ARM Linux and this archive was prepared on an x86-64 environment.

BUILD, INSTALL, AND RUN ON THE PI
1. Extract this archive on the Raspberry Pi 3 B+ (64-bit Raspberry Pi OS).
2. Open a terminal in the ui-slint project directory (the directory containing Cargo.toml).
3. Run:
     ./scripts/build-and-run.sh

The script installs required build dependencies, installs Rust if needed, builds the
application with the Pi profile and desktop+KMS support, installs it to:
     /home/rbd/Motiur/freqmon-ui/ui-slint
and launches it in the current graphical session.

The first build can take 1–3 hours on a Pi 3 B+. It may require a temporary 2 GB swap
file; the build script offers to create one if RAM + swap is below its threshold.

To build/install without launching:
     ./scripts/build-on-pi.sh

To build without installing:
     ./scripts/build-on-pi.sh --no-install

For direct KMS/console mode, after building run from a local TTY:
     SLINT_BACKEND=linuxkms /home/rbd/Motiur/freqmon-ui/ui-slint

Do not run the KMS command from a normal Wayland desktop session. The user needs the
appropriate video, input, and render device permissions.
