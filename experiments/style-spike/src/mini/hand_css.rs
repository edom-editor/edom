//! Option 3: a small hand-written CSS subset, enough for the demo document.
//!
//! What is here: rules of the form `selector, selector { property: value; }` where a selector
//! is tag, `.class` and `#id` compounds joined by the descendant combinator; specificity and
//! source order; a fixed list of inherited properties; a built-in default sheet; about twenty
//! properties with pixel lengths and hex colours.
//!
//! What is not: every other selector (child, sibling, attribute, pseudo-classes such as
//! `:hover`), `!important`, cascade origins and layers, `inherit`/`initial`, custom properties,
//! `calc()`, units other than `px` and `%`, media queries, named colours beyond a handful,
//! shorthand edge cases, and any invalidation: `resolve` restyles the whole tree.

use taffy::{Dimension, LengthPercentage, LengthPercentageAuto, Rect, Size};

use super::boxes::{Display, Resolved, Styles};
use super::dom::{Dom, Element, Kind, NodeId};

#[derive(Debug, Clone, Default)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

impl Compound {
    fn matches(&self, e: &Element) -> bool {
        self.tag.as_deref().is_none_or(|t| t == e.tag())
            && self.id.as_deref().is_none_or(|i| e.attr("id") == Some(i))
            && self.classes.iter().all(|c| e.classes().any(|x| x == c))
    }
}

#[derive(Debug, Clone)]
struct Rule {
    /// Compounds joined by the descendant combinator, outermost first.
    selector: Vec<Compound>,
    specificity: (u32, u32, u32),
    declarations: Vec<(String, String)>,
}

fn parse_compound(text: &str) -> Compound {
    let mut compound = Compound::default();
    let mut rest = text;
    let end = rest.find(['.', '#']).unwrap_or(rest.len());
    if end > 0 && &rest[..end] != "*" {
        compound.tag = Some(rest[..end].to_ascii_lowercase());
    }
    rest = &rest[end..];
    while !rest.is_empty() {
        let kind = rest.as_bytes()[0];
        let end = rest[1..].find(['.', '#']).map_or(rest.len(), |i| i + 1);
        let name = rest[1..end].to_owned();
        if kind == b'#' {
            compound.id = Some(name);
        } else {
            compound.classes.push(name);
        }
        rest = &rest[end..];
    }
    compound
}

fn parse_sheet(css: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else {
            break;
        };
        let selectors = &rest[..open];
        let body = &rest[open + 1..open + close];
        let declarations: Vec<(String, String)> = body
            .split(';')
            .filter_map(|d| d.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        for selector in selectors.split(',') {
            let compounds: Vec<Compound> =
                selector.split_whitespace().map(parse_compound).collect();
            if compounds.is_empty() {
                continue;
            }
            let specificity = compounds.iter().fold((0, 0, 0), |s, c| {
                (
                    s.0 + u32::from(c.id.is_some()),
                    s.1 + c.classes.len() as u32,
                    s.2 + u32::from(c.tag.is_some()),
                )
            });
            rules.push(Rule {
                selector: compounds,
                specificity,
                declarations: declarations.clone(),
            });
        }
        rest = &rest[open + close + 1..];
    }
    rules
}

fn matches(dom: &Dom, rule: &Rule, id: NodeId) -> bool {
    let Some((last, ancestors)) = rule.selector.split_last() else {
        return false;
    };
    let element = dom.node(id).element().expect("element");
    if !last.matches(element) {
        return false;
    }
    // Greedy match of the remaining compounds against ancestors, innermost first.
    let mut wanted = ancestors.iter().rev().peekable();
    let mut current = dom.node(id).parent;
    while let (Some(compound), Some(node)) = (wanted.peek(), current) {
        if dom.node(node).element().is_some_and(|e| compound.matches(e)) {
            wanted.next();
        }
        current = dom.node(node).parent;
    }
    wanted.peek().is_none()
}

fn px(value: &str) -> Option<f32> {
    let v = value.trim();
    v.strip_suffix("px").unwrap_or(v).parse().ok()
}

fn color(value: &str) -> Option<[u8; 4]> {
    let v = value.trim();
    match v {
        "transparent" => return Some([0; 4]),
        "white" => return Some([0xff; 4]),
        "black" => return Some([0, 0, 0, 0xff]),
        _ => {}
    }
    let hex = v.strip_prefix('#')?;
    let n = |s: &str| u8::from_str_radix(s, 16).ok();
    match hex.len() {
        3 => Some([
            n(&hex[0..1])? * 17,
            n(&hex[1..2])? * 17,
            n(&hex[2..3])? * 17,
            0xff,
        ]),
        6 => Some([n(&hex[0..2])?, n(&hex[2..4])?, n(&hex[4..6])?, 0xff]),
        _ => None,
    }
}

/// `a`, `a b`, `a b c` or `a b c d` as top, right, bottom, left.
fn sides(value: &str) -> Option<[f32; 4]> {
    let v: Vec<f32> = value.split_whitespace().map(px).collect::<Option<_>>()?;
    match v[..] {
        [a] => Some([a, a, a, a]),
        [a, b] => Some([a, b, a, b]),
        [a, b, c] => Some([a, b, c, b]),
        [a, b, c, d] => Some([a, b, c, d]),
        _ => None,
    }
}

fn dimension(value: &str) -> Option<Dimension> {
    let v = value.trim();
    if let Some(p) = v.strip_suffix('%') {
        return Some(Dimension::percent(p.parse::<f32>().ok()? / 100.0));
    }
    px(v).map(Dimension::length)
}

fn apply(style: &mut Resolved, property: &str, value: &str) {
    let lp = LengthPercentage::length;
    let lpa = LengthPercentageAuto::length;
    match property {
        "display" => match value {
            "none" => style.display = Display::None,
            "inline" => style.display = Display::Inline,
            "flex" => {
                style.display = Display::Block;
                style.taffy.display = taffy::Display::Flex;
            }
            _ => {
                style.display = Display::Block;
                style.taffy.display = taffy::Display::Block;
            }
        },
        "margin" => {
            if let Some([t, r, b, l]) = sides(value) {
                style.taffy.margin = Rect {
                    top: lpa(t),
                    right: lpa(r),
                    bottom: lpa(b),
                    left: lpa(l),
                };
            }
        }
        "margin-top" => style.taffy.margin.top = lpa(px(value).unwrap_or(0.0)),
        "margin-bottom" => style.taffy.margin.bottom = lpa(px(value).unwrap_or(0.0)),
        "padding" => {
            if let Some([t, r, b, l]) = sides(value) {
                style.taffy.padding = Rect {
                    top: lp(t),
                    right: lp(r),
                    bottom: lp(b),
                    left: lp(l),
                };
            }
        }
        "border" | "border-top" => {
            for part in value.split_whitespace() {
                if let Some(w) = px(part) {
                    style.taffy.border = if property == "border" {
                        Rect {
                            top: lp(w),
                            right: lp(w),
                            bottom: lp(w),
                            left: lp(w),
                        }
                    } else {
                        Rect {
                            top: lp(w),
                            ..style.taffy.border
                        }
                    };
                } else if let Some(c) = color(part) {
                    style.border_color = c;
                } else {
                    style.border_dashed = part == "dashed";
                }
            }
        }
        "border-color" => style.border_color = color(value).unwrap_or(style.border_color),
        "border-radius" => style.border_radius = px(value).unwrap_or(0.0),
        "background" | "background-color" => {
            style.background = color(value).unwrap_or(style.background);
        }
        "color" => style.color = color(value).unwrap_or(style.color),
        "font-size" => style.font_size = px(value).unwrap_or(style.font_size),
        "font-weight" => style.bold = value == "bold" || value.parse::<u32>().is_ok_and(|w| w >= 600),
        "font-family" => style.monospace = value.contains("monospace") || value.contains("Menlo"),
        "line-height" => style.line_height = value.parse().ok(),
        "text-decoration" => style.underline = value.contains("underline"),
        "flex" => {
            if let Ok(grow) = value.parse::<f32>() {
                style.taffy.flex_grow = grow;
                style.taffy.flex_shrink = 1.0;
                style.taffy.flex_basis = Dimension::length(0.0);
            }
        }
        "flex-direction" => {
            style.taffy.flex_direction = if value == "column" {
                taffy::FlexDirection::Column
            } else {
                taffy::FlexDirection::Row
            };
        }
        "gap" => {
            if let Some(g) = px(value) {
                style.taffy.gap = Size {
                    width: lp(g),
                    height: lp(g),
                };
            }
        }
        "width" => style.taffy.size.width = dimension(value).unwrap_or(Dimension::auto()),
        "height" => style.taffy.size.height = dimension(value).unwrap_or(Dimension::auto()),
        "min-height" => {
            if let Some(v) = px(value) {
                style.taffy.min_size.height = lpa(v);
            }
        }
        _ => {}
    }
}

/// The built-in sheet: what a user-agent stylesheet does for the tags the demo uses.
const DEFAULT_SHEET: &str = "
  html, body, div, p, h1, h2, h3, pre { display: block; }
  head, style, script, title, meta, link { display: none; }
  body { margin: 8px; }
  h1 { font-size: 32px; font-weight: bold; margin: 21px 0; }
  p { margin: 16px 0; }
  b, strong { font-weight: bold; }
  a { color: #0000ee; text-decoration: underline; }
  code, pre { font-family: monospace; }
  canvas { display: block; }
";

/// The parsed sheets of a document: the default sheet followed by its `<style>` elements.
pub struct Sheets {
    rules: Vec<Rule>,
}

impl Sheets {
    pub fn from_dom(dom: &Dom) -> Sheets {
        let mut rules = parse_sheet(DEFAULT_SHEET);
        // Default rules lose to author rules of any specificity.
        let author_start = rules.len();
        for style in dom.by_tag("style") {
            rules.extend(parse_sheet(&dom.text_content(style)));
        }
        let mut order: Vec<usize> = (0..rules.len()).collect();
        order.sort_by_key(|i| (*i >= author_start, rules[*i].specificity, *i));
        Sheets {
            rules: order.into_iter().map(|i| rules[i].clone()).collect(),
        }
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Style every element of the tree, top down. There is no invalidation: after any change
    /// the whole tree is restyled.
    pub fn resolve(&self, dom: &Dom) -> Styles {
        let mut styles: Styles = (0..dom.nodes.len()).map(|_| None).collect();
        let mut stack = vec![Dom::ROOT];
        while let Some(id) = stack.pop() {
            let node = dom.node(id);
            if let Kind::Element(element) = &node.kind {
                let parent = node.parent.and_then(|p| styles[p as usize].as_ref());
                // Inherited properties come from the parent; the rest start at their initial
                // values.
                let mut style = match parent {
                    Some(p) => Resolved {
                        color: p.color,
                        font_size: p.font_size,
                        bold: p.bold,
                        monospace: p.monospace,
                        line_height: p.line_height,
                        underline: p.underline && p.display == Display::Inline,
                        ..Resolved::default()
                    },
                    None => Resolved::default(),
                };
                for rule in &self.rules {
                    if matches(dom, rule, id) {
                        for (property, value) in &rule.declarations {
                            apply(&mut style, property, value);
                        }
                    }
                }
                if let Some(inline) = element.attr("style") {
                    for (property, value) in inline.split(';').filter_map(|d| d.split_once(':')) {
                        apply(&mut style, property.trim(), value.trim());
                    }
                }
                style.leaf = element.tag() == "canvas";
                styles[id as usize] = Some(style);
            }
            stack.extend(node.children.iter().rev());
        }
        styles
    }
}
