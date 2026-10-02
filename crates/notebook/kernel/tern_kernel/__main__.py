"""Entry point: ``python -u -m tern_kernel [--figure-format png|retina|svg]``."""

import sys

from tern_kernel.kernel import main

if __name__ == "__main__":
    main(sys.argv[1:])
