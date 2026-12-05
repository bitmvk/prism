# Basic reference outputs

`tone_presence.rs` checks `builtin.tone` + `builtin.presence` against these renders of the
`builtin.basic` tool (v4) they replaced. Each `<case>.f32` is one 48 × 32 F16-output render
of the `CASES` entry of the same name in `tone_presence.rs`, on its `scene()`: little-endian
f32 RGBA, row-major (24 576 bytes).

Basic is gone, so they can't be regenerated on this branch. To make them again, check out
`d2f18c5` (the last commit with `builtin.basic`), copy `tone_presence.rs`'s `CASES`,
`scene`, `set` and `reference_path` into a test there, and run:

```rust
#[test]
#[ignore]
fn capture_basic_reference() {
    let eng = engine();
    for (case, edits) in CASES {
        let mut rec = scene(&eng, case);
        let id = push(&eng, &mut rec, "builtin.basic", |_| {});
        for &(k, v) in *edits {
            set(&eng, &mut rec, id, k, v);
        }
        let out = render(&eng, &rec);
        let bytes: Vec<u8> = out
            .data
            .iter()
            .flat_map(|p| p.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        std::fs::write(reference_path(case), bytes).unwrap();
    }
}
```
