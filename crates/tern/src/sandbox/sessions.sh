# The VM's sessions, for its reaper and a launcher's teardown (POSIX sh).
# A pane's session has a token: /run/tern/<token>.sid holds its session id
# in the VM, /run/tern/<token>.beat its launcher's heartbeat on the host.

# Prints the processes of session $1.
members() {
	want=$1
	for dir in /proc/[0-9]*; do
		{ read -r stat < "$dir/stat"; } 2>/dev/null || continue
		# Past the command name, which may hold spaces: state, parent,
		# group, session.
		set -- ${stat##*) }
		[ "$4" = "$want" ] && echo "${dir#/proc/}"
	done
}

# Ends the session of token $1 (HUP, KILL what is left a second later) and
# forgets it.
end() {
	sid=
	{ read -r sid < "/run/tern/$1.sid"; } 2>/dev/null
	case $sid in
	'' | *[!0-9]* | 0 | 1) ;;
	*)
		pids=$(members "$sid")
		if [ -n "$pids" ]; then
			kill -s HUP $pids 2>/dev/null
			tries=0
			while [ $tries -lt 10 ] && pids=$(members "$sid") && [ -n "$pids" ]; do
				sleep 0.1
				tries=$((tries + 1))
			done
			[ -n "$pids" ] && kill -s KILL $pids 2>/dev/null
		fi
		;;
	esac
	rm -f "/run/tern/$1.sid" "/run/tern/$1.beat" "/tmp/tern/$1"
}
