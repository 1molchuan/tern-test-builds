---
title: Field notes
tags: [fixture, markdown]
---

# Field notes

A fixture with *every* construct the Markdown view shows: **strong**, *emphasis*,
~~strikethrough~~, `inline code`, a [link](https://example.com "Example"), an
autolink <https://stencil.dev>, a [reference link][ref], a footnote[^1] and
inline math $e^{i\pi} + 1 = 0$.

## Lists

- Bullets
  - nested once
    - nested twice
- with a second item

1. Numbered
2. Lists
   1. nested and numbered

### Tasks

- [x] Draft the plan
- [x] Write the fixtures
- [ ] Render every golden
- [ ] Ship it

## Table

| Kind      | Opens as     | Edits | Size   |
|:----------|:------------:|:-----:|-------:|
| Code      | Text         | yes   | 12 KB  |
| Markdown  | Rendered     | yes   | 4 KB   |
| Image     | Image        | no    | 163 KB |
| Binary    | Hex          | no    | 4 KB   |

## Callouts

> A plain quote, with a second line
> that continues it.

> [!NOTE]
> Notes carry context the reader may skip.

> [!WARNING]
> Warnings say what goes wrong and how to avoid it.

> [!TIP]
> Tips shorten the path.

## Code

```rust
fn main() {
	let greeting = "hello";
	println!("{greeting}, world");
}
```

```sh
cargo run -p stencil-tern -- shot file-md-rendered
```

    An indented code block
    keeps its spacing.

## Math

$$
\int_0^1 x^2 \, dx = \frac{1}{3}
$$

## Diagram

```mermaid
graph LR
  Open --> Load --> Show
  Show --> Edit --> Save
  Save --> Show
```

## Images

![A wide gradient with alpha](wide.png "wide.png")

A missing image shows its alt text: ![missing](nope.png)

---

## Headings all the way down

#### Fourth level

##### Fifth level

###### Sixth level

Line with a hard break\
and the line after it.

<details>
<summary>Raw HTML</summary>

Shown as source.

</details>

[ref]: https://example.com/reference "Reference"
[^1]: The footnote's text.
