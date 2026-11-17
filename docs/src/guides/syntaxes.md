# Custom Syntax Highlighting

Tern highlights code in file blocks, diffs and Markdown code blocks with
[Sublime syntaxes](https://www.sublimetext.com/docs/syntax.html). Add your own
to teach it a language, or to replace a built-in one.

```yaml
%YAML 1.2
---
name: Zed
file_extensions: [zed]
scope: source.zed

contexts:
  main:
    - match: '//.*'
      scope: comment.line.double-slash.zed
    - match: '\b(?:widget|gadget)\b'
      scope: keyword.control.zed
    - match: '"'
      push: string

  string:
    - meta_scope: string.quoted.double.zed
    - match: '\\.'
      scope: constant.character.escape.zed
    - match: '"'
      pop: true
```

Save this as `<config>/syntaxes/zed.sublime-syntax` (Settings › Advanced ›
Syntaxes folder shows the path; make the folder if it is missing), restart
Tern, and `.zed` files, `zed` code blocks and diffs of `.zed` files are
highlighted.

- A syntax lists the `file_extensions` it highlights; its `name` is what a
  code block's language names (`zed`, case-insensitive).
- An extension may have a dot in it: one that lists `blade.php` highlights
  `view.blade.php`, while other `.php` files stay PHP. The longest extension a
  syntax lists wins.
- One that lists an extension or takes a name a built-in syntax has replaces
  it: a `Rust` syntax in the folder highlights Rust.
- Tern colors the scopes by their prefix, as the built-in syntaxes' are:
  `comment`, `string`, `constant.numeric`, `constant.language`,
  `constant.character.escape`, `keyword`, `storage.type`, `entity.name.function`,
  `entity.name.type`, `support.type`, `variable`, `punctuation`, `markup.heading`,
  `markup.inserted` and `markup.deleted` each have a color in the theme. A scope
  none of these start has no color.
- A file that does not load (invalid YAML, a regex that does not compile) is
  skipped and named in Tern's log (Settings › Advanced › Open logs); the
  others still load.
- Tern reads the folder as it starts. With syntaxes in it the first
  highlight waits about 0.2 s longer.
