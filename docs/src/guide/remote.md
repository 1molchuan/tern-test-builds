# Remote Hosts and Phones

Tern can show the sessions of another machine in your window, as if they
ran locally: their shells, agents and files run there. Phones and tablets
work the same way, with your computer as the host.

## Adding a host

**Add remote host…** ⌃⌘N (Ctrl+Shift+Y) sets a machine up over your own
`ssh`, so your `~/.ssh/config`, keys and jump hosts apply. It logs in,
installs Tern there if needed (in your home folder, never with `sudo`),
starts Tern's remote service as your user, adds this device's key to the
host's `authorized_keys` and pins the host's key. The same from a shell:

```sh
tern remote setup [user@]HOST[:SSH-PORT]
```

Tern then connects over UDP port 8376, or through Stencil's relay when that
port can't be reached.

## Working with hosts

| Command | Does |
| --- | --- |
| **Switch host…** ⌃⌘H (Ctrl+Shift+J) | Show another host's sessions |
| **New session on host…** | Start a session there |
| **Disconnect from host…** | Close the connection; the host's programs keep running |
| **Forget saved host…** | Remove a host from the list |
| **Update remote host…** | Update a host running an older Tern (also **Update** on its row in Settings › Hosts, or `tern remote update HOST`): it installs the newest build there with your Stencil sign-in, and your sessions there carry on |

The Files pane works on the host's files; **Files: Upload files to remote
folder…** and **Files: Download to this machine** copy between machines.
In a shell on the host, `tern download PATH` and `tern upload` do the same.

Settings › Hosts lists the hosts you use, the ones in your SSH config, and
the host keys Tern has pinned. **Connection notices** says when a host
can't be reached or drops. Settings › Sessions › At launch › Reconnect to
remote hosts attaches the hosts the last window used when Tern starts.

## Serving this machine

To let your other devices reach this computer, Settings › Hosts › Sharing ›
Share sessions lets the remote service offer this machine's sessions. On
Windows, phones and other computers can't connect yet. From a shell:

- `tern remote install --user` sets up your own remote service and prints
  the host key fingerprint clients are asked to trust.
- `sudo tern remote install` (macOS and Linux) sets up the system service,
  which lets several users log in. It runs Tern as root, so it runs only a
  copy root alone can change: installed from a Tern you could change (in
  `~/.local/bin`, or an app bundle you own), it copies Tern to
  `/usr/local/lib/tern-remote` (Linux) or `/Library/Application Support/Tern`
  (macOS) and runs that copy, which updates itself. Run it again to move an
  older system service onto the copy.
- `tern remote serve --user` runs the service in the foreground.
- `tern remote host-key --user` prints the host key again.
- `tern remote trust HOST[:PORT] SHA256:…`, on the connecting device, pins
  a host's key as `host-key` printed it.
- `tern remote hosts`, `tern remote discover` and `tern remote forget
  ADDRESS` list saved hosts, find hosts nearby and forget one.

## Phones and tablets

Tern for iPhone, iPad and Android drives your computer's sessions. On the
computer, **Connect from mobile…** shows a pairing code to scan with the
app. See [Tern on iPhone, iPad and Android](../guides/mobile.md) for getting
the app, pairing and adding hosts by address.

A paired computer reaches the phone while the app is closed: an agent that
starts waiting for you sends a notification, and while agents work a Live
Activity (iOS) or an ongoing notification (Android) shows what they do.
Settings › Agents › Notifications › Live Activity turns that off.

## When a host doesn't connect

```sh
tern remote doctor [user@]HOST
```

tests each step between this machine and the host on its own (the address,
your keys, UDP to the port, the relay, the pinned host key and logging in)
and prints `ok`, `warn`, `FAIL` with the fix, or `skip` for each. On the
host, `tern remote doctor --host` checks the service's side.
