# Makes the host's user known to a new VM (POSIX sh, as root): $1 uid, $2
# gid, $3 name, $4 home (the host's, mounted at the same path). Like Apple's
# `container machine` user setup: entries appended to the group and password
# files, ids the image already has left alone; the shell is bash when the
# image has it.
has() {
	while IFS=: read -r _ _ id _; do
		[ "$id" = "$2" ] && return 0
	done < "$1"
	return 1
}
shell=/bin/sh
[ -x /bin/bash ] && shell=/bin/bash
has /etc/group "$2" || echo "$3:x:$2:" >> /etc/group
if ! has /etc/passwd "$1"; then
	echo "$3:x:$1:$2::$4:$shell" >> /etc/passwd
	[ -f /etc/shadow ] && echo "$3:!:19000:0:99999:7:::" >> /etc/shadow
fi
exit 0
