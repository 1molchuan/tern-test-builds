# A pane's session in the VM (POSIX sh): notes its session id where the
# launcher's teardown and the VM's reaper find it ($1 is the session's
# token), then becomes the program (the other arguments), or a login sh
# when the VM has no such program.
token=$1
shift
read -r stat < /proc/$$/stat
# Past the command name, which may hold spaces: state, parent, group,
# session.
session() { echo "$4"; }
session ${stat##*) } > "/run/tern/$token.sid.new" &&
	mv -f "/run/tern/$token.sid.new" "/run/tern/$token.sid"
if command -v "$1" > /dev/null 2>&1; then
	exec "$@"
fi
echo "tern sandbox: no $1 in the sandbox's image; starting sh" >&2
exec sh -l
