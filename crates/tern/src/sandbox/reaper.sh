
# The VM's main process. Every 5 s it forgets sessions that ended and ends
# those whose launcher stopped beating for 30 s (killed, or its daemon
# crashed); once no session has been there for 60 s it exits, which stops
# the VM (and `--rm` deletes it). Its notes (each session's last beat and
# when it changed) stay in the VM's /tmp.
mkdir -p /tmp/tern
idle=$(date +%s)
while :; do
	now=$(date +%s)
	for beat in /run/tern/*.beat; do
		[ -e "$beat" ] || continue
		token=${beat##*/}
		token=${token%.beat}
		idle=$now
		count=
		{ read -r count < "$beat"; } 2>/dev/null
		seen=-
		since=$now
		{ read -r seen since < "/tmp/tern/$token"; } 2>/dev/null
		if [ "${count:--}" != "$seen" ]; then
			echo "${count:--} $now" > "/tmp/tern/$token"
		elif [ $((now - since)) -ge 30 ]; then
			end "$token"
			continue
		fi
		sid=
		{ read -r sid < "/run/tern/$token.sid"; } 2>/dev/null
		if [ -n "$sid" ] && [ -z "$(members "$sid")" ]; then
			rm -f "/run/tern/$token.sid" "/run/tern/$token.beat" "/tmp/tern/$token"
		fi
	done
	[ $((now - idle)) -ge 60 ] && exit 0
	sleep 5
done
