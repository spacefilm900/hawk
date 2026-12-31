# Convenience wrappers. The real recipes live in tools/.
# `make check` runs every local suite and prints a pass/fail summary.
# It does not modify any test files.
# `make challenge` runs the Independent POSIX AWK Challenge at tag v0.6.
.PHONY: check challenge

check:
	tools/check.sh

challenge:
	cargo build --release
	tools/posix_challenge.sh

