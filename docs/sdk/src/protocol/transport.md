# Transport

TSP travels in-band on the pane's pty as APC strings. That works over ssh,
stays ordered with every other byte the program writes, and lets Tern's
session daemon keep and replay surfaces with no second channel.

## Framing

```text
ESC _ tsp ; <verb> [; <key>=<value>]* ; <body> ESC \
```

- `verb` is one letter (below). `key=value` parameters are ASCII and never
  contain `;`.
- `body` is UTF-8 JSON, or base64 for `b`. JSON escapes every control
  character, so a body never contains ESC or BEL; Tern treats an 8-bit
  `0x9C` inside the string as payload, not a terminator, so raw UTF-8 is safe.
- Only the 7-bit `ESC \` ends a message. Never send BEL-terminated TSP.
- Unknown verbs and unknown JSON fields are ignored in both directions. New
  fields are optional forever; an incompatible change bumps the protocol
  version (see [Handshake](handshake.md)).

| Verb | Direction | Meaning |
| --- | --- | --- |
| `q` | program → terminal | A query: `hello`, blob presence ([Handshake](handshake.md)) |
| `o` | program → terminal | Open a surface ([Surfaces](surfaces.md)) |
| `f` | program → terminal | A frame: an atomic batch of document ops ([Documents and Frames](documents.md)) |
| `b` | program → terminal | A blob (below) |
| `t` | program → terminal | The program palette ([Palette, Stylesheets and Icons](theme.md#program-palette)) |
| `s` | program → terminal | A stylesheet ([Palette, Stylesheets and Icons](theme.md#stylesheets)) |
| `x` | program → terminal | Close a surface ([Surfaces](surfaces.md)) |
| `r` | terminal → program | The reply to a `q` |
| `e` | terminal → program | An event ([Input and Events](input.md)) |

Terminal → program messages travel on the pty's *input* side, like the
replies to DA or OSC 11. Read your input with an escape-sequence buffer that
takes whole APC strings (they can be large: up to the 24 MiB a joined message
may reach) and routes `ESC _ tsp;` strings to your TSP code before key
handling. Never echo or print them.

A frame that appends streamed Markdown and marks a card done:

```text
ESC _ tsp;f;{"sf":"s1","s":812,"ops":[["text","a41","append"," and then the parser"],["set","t9",{"tone":"success","status":"done"}]]} ESC \
```

## Chunking

A body larger than the negotiated `apc` limit (65 536 bytes unless the hello
reply says otherwise) is split across messages with the same verb, each
carrying `c=<chunk-id>` (a token you choose) and, on every chunk except the
last, `m=1`. Tern joins the bodies byte by byte before parsing:

```text
ESC _ tsp;f;c=k7;m=1;{"sf":"s1","s":9,"ops":[["text","log","append","…first 65 000 bytes… ESC \
ESC _ tsp;f;c=k7;…the rest…"]]} ESC \
```

A sequence is dropped, and you receive an `error` event, when another TSP
message with the same `c` interrupts it, on RIS, or after 1 s without a
chunk. Tern never parses a single string over 262 144 bytes, so keep chunks
under the limit; a joined message may reach 24 MiB.

## Blobs

`b` sends binary data, an image an `image` node shows, once:

```text
ESC _ tsp;b;id=<sha256 hex>;mime=image/png;<base64> ESC \
```

- `id` is the hex SHA-256 of the decoded bytes (64 digits; nodes name the
  blob by its lowercase form). Tern rejects a blob whose bytes don't match
  it. `mime` is optional.
- A blob is at most 16 MiB decoded, and chunks like any message.
- Blobs are content-addressed, shared by the pane's surfaces, and kept on
  disk by Tern, so a restored screen shows its images without a resend. Ask
  which you still need to send with the `blobs` query
  ([Handshake](handshake.md#other-queries)).

## Windows

On Windows the pty is a ConPTY, whose host (`OpenConsole.exe` or conhost) sits
between Tern and the program in both directions.

**Terminal → program.** ConPTY's input parser discards APC strings, so
`ESC _ tsp;…` input would never reach the program. It passes OSC strings
through raw, so Tern writes terminal → program messages into a ConPTY as

```text
ESC ] 877 ; tsp ; <verb> [; <key>=<value>]* ; <body> ESC \
```

with the body byte for byte the same except for U+0080–U+009F: the parser
takes C1 controls inside the string and U+009C would end it, so those code
points (only ever inside a JSON string) travel as their JSON escapes
`\u0080`…`\u009f`. Accept both framings, and a BEL-terminated OSC 877, and
treat them alike. OSC 877 is only ever terminal → program; terminals on macOS
and Linux keep APC.

**Program → terminal.** Messages stay APC. The inbox conhost of Windows
re-renders the program's output and drops APC, so TSP needs the ConPTY that
Tern bundles (`conpty.dll` and `OpenConsole.exe`, installed next to
`tern.exe`). That host writes the program's output to the terminal as it is
and leaves queries such as DA1 to the terminal, so the hello and its DA1
sentinel reach Tern in order and are answered in order.
