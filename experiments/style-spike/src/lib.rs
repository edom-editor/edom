//! Shared pieces of the style spike. See `docs/experiments/style-spike.md`.

pub mod blitz_support;
pub mod gpu;
pub mod leaf;
pub mod mini;
pub mod stats;

/// The small HTML + CSS document all three options render: nested divs, a flex row, padding,
/// border and background, a heading, a paragraph with a link and an inline bold span.
pub const DEMO_HTML: &str = r#"<!doctype html>
<html>
<head>
<style>
  body { margin: 0; font-family: Helvetica, Arial, sans-serif; font-size: 15px; color: #222; background: #f6f6f2; }
  .page { padding: 20px; }
  h1 { font-size: 28px; margin: 0 0 12px 0; color: #223; }
  p { margin: 0 0 14px 0; line-height: 1.45; }
  a { color: #0a58ca; }
  .row { display: flex; gap: 14px; margin-bottom: 16px; }
  .card { flex: 1; padding: 12px 14px; border: 2px solid #8a94c8; background: #eceffd; border-radius: 8px; }
  .card.warm { border-color: #c89a6a; background: #fdf3e6; flex: 2; }
  .card .title { font-weight: bold; margin-bottom: 6px; }
  .outer { border: 1px solid #999; padding: 10px; background: #fff; }
  .inner { border: 1px dashed #c33; padding: 8px; margin-top: 8px; background: #fff5f5; }
  code { font-family: Menlo, monospace; background: #e8e8e8; padding: 1px 4px; }
</style>
</head>
<body>
<div class="page">
  <h1 id="title">Styled tree spike</h1>
  <p id="para">A paragraph with a <a id="link" href="https://example.org/">link to somewhere</a>,
  an inline <b id="bold">bold span</b>, and enough text that it has to wrap onto a second line in
  an 800 pixel wide viewport, so inline layout does real work.</p>
  <div class="row">
    <div class="card" id="card1"><div class="title">Flex item one</div>flex: 1, padding, border, background.</div>
    <div class="card warm" id="card2"><div class="title">Flex item two</div>flex: 2 with a <code>code</code> span.</div>
    <div class="card" id="card3"><div class="title">Flex item three</div>Same row.</div>
  </div>
  <div class="outer" id="outer">Outer div
    <div class="inner" id="inner">Nested div with its own border and padding.</div>
  </div>
</div>
</body>
</html>"#;

