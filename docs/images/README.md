# Images

`demo/` has the clips of the [README](../../README.md) and the [tour](../tour.md). They are
filmed from the app itself, with no window on the screen, by `scripts/demo.py`: each
`demo/NAME.gif` is made from the script `demo/shots/NAME.script` at the repository's root,
whose first line says what it shows. [The specification](../spec/shell/film.md) says how,
and what keeps the owner's own files out of a film.

To film them again with an app that is built:

```sh
nix develop
cargo build -p edom-webview --example invisible
python3 scripts/demo.py --app target/edom.app --watch target/debug/examples/invisible \
    --shots git,help --copy-to docs/images/demo
```

`just demo` builds the app first. Without `--shots` every clip is made. Some need a program
on `PATH`: `agda`, `helia`, `jj`, `latexmk`, `rust-analyzer`. The pages shown are the demo's
own (`demo/pages/`) or the documentation of Rust's standard library (MIT or Apache-2.0).
Look at every frame before you commit a clip, and keep it under 1.5 MB.
