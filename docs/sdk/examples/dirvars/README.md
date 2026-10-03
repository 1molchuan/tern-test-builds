# dirvars

Gives each new shell the variables of the `.tern-env` files between its
directory and your home directory. A file nearer the shell's directory
overrides a farther one; `TERN_DIRVARS` lists the files that applied,
farthest first, separated by `:`.

```sh
# ~/src/webapp/.tern-env
APP_ENV=development
DATABASE_URL=postgres://localhost:5432/${APP_ENV}
```

The format is one `KEY=VALUE` per line with `#` comments, an optional
`export ` prefix, bare, `'single-quoted'` (literal) or `"double-quoted"`
values, and `${NAME}` expansion of earlier keys. `sample.tern-env` shows
every form.

A shell already running keeps its environment. When it `cd`s into a
directory whose `.tern-env` files differ from the ones it started with, a
toast says so, once per directory; new panes there pick the files up.

## Install

From the repository root:

```sh
tern plugin install docs/sdk/examples/dirvars
```

or, to load it in place and reload on every save:

```sh
tern plugin link docs/sdk/examples/dirvars
```

## Limits

- Only shells Tern starts after the plugin loads get the variables.
- A shell's startup files run after the variables are set and can change
  them; a login shell rebuilds `PATH`.
- `${NAME}` falls back to the Tern daemon's environment, not the shell's.
- Variables named `TERN_*` are reserved and skipped; files over 64 KiB are
  skipped. Problems are logged under `tern::plugin`.

Walkthrough: `docs/sdk/src/examples/dirvars.md`.
