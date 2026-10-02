# Replays a recorded `just tern-install` (a cargo build with a future-incompatibility warning, then
# bundle, sign and install) for the lens-just golden.
install:
    @cat ../../../lens/tests/fixtures/rust/just_install.txt
