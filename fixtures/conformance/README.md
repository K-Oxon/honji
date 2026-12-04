# `honji` Engine Conformance Fixtures

This directory contains language- and engine-level conformance test fixtures shared across `honji-core`, `honji-cli`, and `honji-wasm`.

## Fixture Files

1. [`overlapping_ignore_abcd.json`](./overlapping_ignore_abcd.json)
   Verifies interval-overlap suppression for `ignore_patterns` and built-in `protected.toml` entries. Any rule match whose UTF-8 byte span `[start, end)` overlaps an ignored or protected interval must be suppressed, whereas adjacent non-overlapping matches must remain active.
2. [`markdown_reference_and_obsidian_links.json`](./markdown_reference_and_obsidian_links.json)
   Verifies Markdown exclusion extraction across `commonmark`, `gfm`, and `obsidian` flavors (reference link definitions, autolinks, inline/fenced code, YAML frontmatter, wikilinks, embeds, editable-region `@bos`/`@eos` isolation, and `quote_policy`).
3. [`utf16_surrogate_crlf_bom.json`](./utf16_surrogate_crlf_bom.json)
   Verifies preservation of UTF-8 BOM (`U+FEFF`) and CRLF (`\r\n`) line endings, exact UTF-8 byte vs. UTF-16 code-unit offset mapping around non-BMP scalar values (`U+1F50D`, `U+20B9F`), and rejection of unpaired UTF-16 surrogates with `InvalidUtf16`.
4. [`non_idempotent_boundary.json`](./non_idempotent_boundary.json)
   Verifies detection of non-idempotent single-pass fixes (`NonIdempotentFix`), NFD combining dakuten (`U+3099`) matching-view reverse mapping, and rejection of matches bordered by combining marks or variation selectors (`U+FE00..=U+FE0F`, `U+E0100..=U+E01EF`).
