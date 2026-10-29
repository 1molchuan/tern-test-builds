#!/bin/sh
# Old ↔ new Tern remoting interop (plan 01 P1, a permanent guard for D8.7):
# each Tern serves `--user` in turn while the other logs in with
# `tern remote doctor`, whose `auth` check runs a full login and prints the
# identity the host accepted (`accepted: <principal> via <method> from
# <addr> as <user>@<host>`: the acting hop `tern whoami` shows in a pane).
# A case passes when that identity, without its `from`, equals the one the
# new client gets from the new server.
#
# Usage: crates/net/tests/interop.sh OLD_TERN NEW_TERN [udp|iroh|both]
#
# OLD_TERN is the last released Tern (`tern-v*` tag) built from its tag:
#   git -C /work/stencil worktree add /work/.tree/tern-release tern-v0.9.7
#   (cd /work/.tree/tern-release && cango build -p stencil-tern --release --bin tern)
# NEW_TERN is this branch's: cango build -p stencil-tern --release --bin tern
#
# UDP runs on loopback with relay and pkarr off. iroh runs by endpoint id
# through the production relay and pkarr (iroh.stencil.so): a client binary
# takes no relay override on its command line, old or new, so the loopback
# relay of `tests/remote.rs` cannot be put between two binaries.
#
# Each case prints `PASS`/`FAIL` with doctor's report; the exit status is
# the number of failed cases.
set -u

old=$1
new=$2
transports=${3:-both}
work=$(mktemp -d)
trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$work"' EXIT
ssh-keygen -q -t ed25519 -N '' -C interop -f "$work/id_ed25519"
failed=0
port=18476

case_run() {
	server=$1 client=$2 name=$3 transport=$4
	dir=$work/$name
	mkdir -p "$dir/server" "$dir/home/.ssh" "$dir/client"
	cp "$work/id_ed25519" "$work/id_ed25519.pub" "$dir/home/.ssh/"
	cp "$work/id_ed25519.pub" "$dir/authorized_keys"
	port=$((port + 1))
	if [ "$transport" = udp ]; then
		infra="--listen 127.0.0.1:$port --relay none --pkarr none"
	else
		infra="--listen 127.0.0.1:$port"
	fi
	# shellcheck disable=SC2086
	"$server" remote serve --user --state-dir "$dir/server" $infra \
		--authorized-keys "$dir/authorized_keys" >"$dir/serve.log" 2>&1 &
	serving=$!
	sleep 2
	key=$("$server" remote host-key --state-dir "$dir/server")
	fingerprint=$(printf '%s' "$key" | sed -n 's/.*"fingerprint": *"\([^"]*\)".*/\1/p')
	endpoint=$(printf '%s' "$key" | sed -n 's/.*"endpoint_id": *"\([^"]*\)".*/\1/p')
	if [ "$transport" = udp ]; then
		target=$(id -un)@127.0.0.1:$port
	else
		target=$(id -un)@$endpoint
		sleep 3 # the pkarr record
	fi
	host=${target#*@}
	env -u SSH_AUTH_SOCK HOME="$dir/home" TERN_CONFIG_DIR="$dir/client" \
		"$client" remote trust "$host" "$fingerprint" >/dev/null
	report=$(env -u SSH_AUTH_SOCK HOME="$dir/home" TERN_CONFIG_DIR="$dir/client" \
		"$client" remote doctor "$target" 2>&1)
	status=$?
	kill "$serving" 2>/dev/null
	wait "$serving" 2>/dev/null
	# Other checks (the relay, a pkarr record with the relay off) may fail
	# without bearing on the login, so doctor's exit status is not used.
	accepted=$(printf '%s\n' "$report" | sed -n 's/.*auth.*accepted: //p' | sed 's/ from [^ ]* as / as /')
	if [ -n "$accepted" ] && { [ -z "${expected:-}" ] || [ "$accepted" = "$expected" ]; }; then
		echo "PASS $name: $accepted"
		expected=$accepted
	else
		echo "FAIL $name (doctor exit $status; identity '${accepted}' vs '${expected:-}')"
		printf '%s\n' "$report" | sed 's/^/    /'
		sed 's/^/    serve: /' "$dir/serve.log" | tail -20
		failed=$((failed + 1))
	fi
}

for transport in udp iroh; do
	[ "$transports" = both ] || [ "$transports" = "$transport" ] || continue
	expected=
	case_run "$new" "$new" "new-client-new-serve-$transport" "$transport"
	case_run "$new" "$old" "old-client-new-serve-$transport" "$transport"
	case_run "$old" "$new" "new-client-old-serve-$transport" "$transport"
done
exit $failed
