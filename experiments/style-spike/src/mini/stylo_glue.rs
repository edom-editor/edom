//! Option 1: Stylo embedded directly, with its node and element traits implemented on the
//! arena in `mini::dom`.
//!
//! The arena itself knows nothing about Stylo. Everything Stylo needs per node (its
//! `ElementData`, the dirty-descendants bit, selector flags, the parsed style attribute, the
//! interned id) lives in a side table indexed by node id, owned by [`StyloDoc`]. The handle the
//! traits are implemented on is a reference to a `(context, node id)` link built for each
//! traversal (Stylo insists on a one-word handle; see [`H`]), so no node holds a pointer back
//! to its tree and tree navigation needs no `unsafe`.
//!
//! `unsafe` is needed for one thing: Stylo mutates an element's `ElementData` through a shared
//! handle during the traversal (`ensure_data`, `mutate_data`, `clear_data`), so the side table
//! keeps it in an `UnsafeCell` and is declared `Sync`, as is the context. This is sound here
//! because the traversal is driven sequentially on one thread and nothing else borrows the
//! cell while it runs. Stylo's own trait methods `set_dirty_descendants`, `ensure_data` and
//! friends are declared `unsafe fn`, so the impl block has to say `unsafe` for them too.
//!
//! The trait surface is ported from blitz-dom 0.3.0-beta.4 `src/stylo.rs` (MIT OR Apache-2.0),
//! cut down: no presentational hints, no pseudo-elements, no animations, no snapshots (so no
//! invalidation on attribute or state changes other than the `style` attribute).

use std::cell::{Cell, UnsafeCell};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use app_units::Au;
use euclid::{Scale, Size2D};
use markup5ever::{LocalName, LocalNameStaticSet, Namespace, NamespaceStaticSet};
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::{BloomFilter, BLOOM_HASH_MASK};
use selectors::matching::{ElementSelectorFlags, MatchingContext, QuirksMode, VisitedHandlingMode};
use selectors::sink::Push;
use selectors::{Element as _, OpaqueElement};
use style::animation::DocumentAnimationSet;
use style::applicable_declarations::ApplicableDeclarationBlock;
use style::bloom::each_relevant_element_hash;
use style::color::AbsoluteColor;
use style::context::{
    RegisteredSpeculativePainter, RegisteredSpeculativePainters, SharedStyleContext, StyleContext,
};
use style::data::{ElementDataMut, ElementDataRef, ElementDataWrapper};
use style::device::servo::FontMetricsProvider;
use style::device::Device;
use style::dom::{LayoutIterator, NodeInfo, OpaqueNode, TDocument, TElement, TNode, TShadowRoot};
use style::font_metrics::FontMetrics;
use style::global_style_data::GLOBAL_STYLE_DATA;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::media_queries::{MediaList, MediaType};
use style::properties::style_structs::Font;
use style::properties::{
    parse_style_attribute, ComputedValues, PropertyDeclarationBlock,
};
use style::queries::values::PrefersColorScheme;
use style::selector_parser::{
    AttrValue, Lang, NonTSPseudoClass, PseudoElement, RestyleDamage, SelectorImpl, SnapshotMap,
};
use style::servo::media_features::PointerCapabilities;
use style::servo_arc::{Arc, ArcBorrow};
use style::shared_lock::{Locked, SharedRwLock, StylesheetGuards};
use style::stylesheets::scope_rule::ImplicitScopeRoot;
use style::stylesheets::{
    AllowImportRules, CssRuleType, DocumentStyleSheet, Origin, Stylesheet, UrlExtraData,
};
use style::stylist::Stylist;
use style::thread_state::{self, ThreadState};
use style::traversal::{recalc_style_at, DomTraversal};
use style::traversal_flags::TraversalFlags;
use style::values::computed::font::{GenericFontFamily, QueryFontMetricsFlags};
use style::values::computed::{CSSPixelLength, Length};
use style::values::{AtomIdent, AtomString, GenericAtomIdent};
use style::{Atom, CaseSensitivityExt};
use style_dom::ElementState;
use style_traits::ToCss;

use super::boxes::{Display, Resolved, Styles};
use super::dom::{Dom, Kind, NodeId};

/// Every bit of layout damage: restyled elements are simply rebuilt.
const ALL_DAMAGE: RestyleDamage = RestyleDamage::from_bits_retain(0b_0000_0000_1110_1111);

/// Stylo's per-node state, kept beside the arena.
struct Side {
    data: UnsafeCell<Option<ElementDataWrapper>>,
    dirty_descendants: AtomicBool,
    handled_snapshot: AtomicBool,
    selector_flags: Cell<ElementSelectorFlags>,
    id: Option<Atom>,
    classes: Vec<Atom>,
    style_attribute: Option<Arc<Locked<PropertyDeclarationBlock>>>,
    state: ElementState,
}

impl Default for Side {
    fn default() -> Self {
        Side {
            data: UnsafeCell::new(None),
            dirty_descendants: AtomicBool::new(false),
            handled_snapshot: AtomicBool::new(false),
            selector_flags: Cell::new(ElementSelectorFlags::empty()),
            id: None,
            classes: Vec::new(),
            style_attribute: None,
            state: ElementState::empty(),
        }
    }
}

// SAFETY: see the module documentation. The style traversal runs on one thread.
unsafe impl Sync for Side {}
unsafe impl Send for Side {}

/// What a handle needs to navigate: the arena, the side table and the lock, and the table of
/// links that handles point into.
pub struct Cx<'a> {
    dom: &'a Dom,
    side: &'a [Side],
    lock: &'a SharedRwLock,
    links: Cell<&'a [Link<'a>]>,
}

/// One per node, built for the duration of a traversal: what a handle points at.
pub struct Link<'a> {
    cx: &'a Cx<'a>,
    id: NodeId,
}

// SAFETY: `Cx` holds a `Cell` that is written once, before the traversal starts, and only read
// during it. See the module documentation for `Side`.
unsafe impl Sync for Cx<'_> {}

/// The handle Stylo's traits are implemented on. Stylo requires it to be exactly one word
/// (`StyleSharingCache::new` asserts the size of its cache entries), so it cannot be a
/// `(context, id)` pair; it is a reference to a per-node [`Link`] that carries the pair.
/// Blitz gets its one-word handle by storing a raw pointer to the tree in every node.
#[derive(Clone, Copy)]
pub struct H<'a>(&'a Link<'a>);

impl<'a> H<'a> {
    fn at(&self, id: NodeId) -> H<'a> {
        H(&self.0.cx.links.get()[id as usize])
    }

    fn node(&self) -> &'a super::dom::Node {
        self.0.cx.dom.node(self.0.id)
    }

    fn side(&self) -> &'a Side {
        &self.0.cx.side[self.0.id as usize]
    }

    fn element(&self) -> &'a super::dom::Element {
        self.node().element().expect("not an element")
    }

    fn sibling(&self, delta: isize) -> Option<H<'a>> {
        let parent = self.node().parent?;
        let siblings = &self.0.cx.dom.node(parent).children;
        let index = siblings.iter().position(|c| *c == self.0.id)? as isize + delta;
        usize::try_from(index)
            .ok()
            .and_then(|i| siblings.get(i))
            .map(|id| self.at(*id))
    }
}

impl PartialEq for H<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}
impl Eq for H<'_> {}
impl Hash for H<'_> {
    fn hash<S: Hasher>(&self, state: &mut S) {
        state.write_u32(self.0.id);
    }
}
impl fmt::Debug for H<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node {}", self.0.id)
    }
}

impl<'a> TDocument for H<'a> {
    type ConcreteNode = H<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        *self
    }
    fn is_html_document(&self) -> bool {
        true
    }
    fn quirks_mode(&self) -> QuirksMode {
        QuirksMode::NoQuirks
    }
    fn shared_lock(&self) -> &SharedRwLock {
        self.0.cx.lock
    }
}

impl NodeInfo for H<'_> {
    fn is_element(&self) -> bool {
        matches!(self.node().kind, Kind::Element(_))
    }
    fn is_text_node(&self) -> bool {
        matches!(self.node().kind, Kind::Text(_))
    }
}

impl<'a> TShadowRoot for H<'a> {
    type ConcreteNode = H<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        *self
    }
    fn host(&self) -> <Self::ConcreteNode as TNode>::ConcreteElement {
        unreachable!("no shadow roots")
    }
    fn style_data<'b>(&self) -> Option<&'b style::stylist::CascadeData>
    where
        Self: 'b,
    {
        None
    }
}

impl<'a> TNode for H<'a> {
    type ConcreteElement = H<'a>;
    type ConcreteDocument = H<'a>;
    type ConcreteShadowRoot = H<'a>;

    fn parent_node(&self) -> Option<Self> {
        self.node().parent.map(|id| self.at(id))
    }
    fn first_child(&self) -> Option<Self> {
        self.node().children.first().map(|id| self.at(*id))
    }
    fn last_child(&self) -> Option<Self> {
        self.node().children.last().map(|id| self.at(*id))
    }
    fn prev_sibling(&self) -> Option<Self> {
        self.sibling(-1)
    }
    fn next_sibling(&self) -> Option<Self> {
        self.sibling(1)
    }
    fn owner_doc(&self) -> Self::ConcreteDocument {
        self.at(Dom::ROOT)
    }
    fn is_in_document(&self) -> bool {
        true
    }
    fn traversal_parent(&self) -> Option<Self::ConcreteElement> {
        self.parent_node().and_then(|node| node.as_element())
    }
    fn opaque(&self) -> OpaqueNode {
        OpaqueNode(self.0.id as usize)
    }
    fn debug_id(self) -> usize {
        self.0.id as usize
    }
    fn as_element(&self) -> Option<Self::ConcreteElement> {
        self.is_element().then_some(*self)
    }
    fn as_document(&self) -> Option<Self::ConcreteDocument> {
        matches!(self.node().kind, Kind::Document).then_some(*self)
    }
    fn as_shadow_root(&self) -> Option<Self::ConcreteShadowRoot> {
        None
    }
}

impl selectors::Element for H<'_> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        // An identity token, not a pointer anyone dereferences.
        let token = NonNull::new((self.0.id as usize).wrapping_add(1) as *mut ()).expect("non-zero");
        OpaqueElement::from_non_null_ptr(token)
    }
    fn parent_element(&self) -> Option<Self> {
        TNode::traversal_parent(self)
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        let mut current = self.sibling(-1);
        while let Some(node) = current {
            if node.is_element() {
                return Some(node);
            }
            current = node.sibling(-1);
        }
        None
    }
    fn next_sibling_element(&self) -> Option<Self> {
        let mut current = self.sibling(1);
        while let Some(node) = current {
            if node.is_element() {
                return Some(node);
            }
            current = node.sibling(1);
        }
        None
    }
    fn first_element_child(&self) -> Option<Self> {
        self.node()
            .children
            .iter()
            .map(|id| self.at(*id))
            .find(|child| child.is_element())
    }
    fn is_html_element_in_html_document(&self) -> bool {
        true
    }
    fn has_local_name(&self, local_name: &LocalName) -> bool {
        self.node().element().is_some_and(|e| e.name.local == *local_name)
    }
    fn has_namespace(&self, ns: &Namespace) -> bool {
        self.element().name.ns == *ns
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.element().name == other.element().name
    }
    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&GenericAtomIdent<NamespaceStaticSet>>,
        local_name: &GenericAtomIdent<LocalNameStaticSet>,
        operation: &AttrSelectorOperation<&AtomString>,
    ) -> bool {
        self.element().attrs.iter().any(|(name, value)| {
            name.local == local_name.0
                && match ns {
                    NamespaceConstraint::Any => true,
                    NamespaceConstraint::Specific(ns) => name.ns == ns.0,
                }
                && operation.eval_str(value)
        })
    }
    fn match_non_ts_pseudo_class(
        &self,
        pseudo_class: &NonTSPseudoClass,
        _context: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        let state = self.side().state;
        match *pseudo_class {
            NonTSPseudoClass::Active => state.contains(ElementState::ACTIVE),
            NonTSPseudoClass::AnyLink => state.intersects(ElementState::VISITED_OR_UNVISITED),
            NonTSPseudoClass::Link => state.contains(ElementState::UNVISITED),
            NonTSPseudoClass::Hover => state.contains(ElementState::HOVER),
            NonTSPseudoClass::Focus => state.contains(ElementState::FOCUS),
            NonTSPseudoClass::Enabled => state.contains(ElementState::ENABLED),
            NonTSPseudoClass::Disabled => state.contains(ElementState::DISABLED),
            _ => false,
        }
    }
    fn match_pseudo_element(
        &self,
        _pseudo: &PseudoElement,
        _context: &mut MatchingContext<Self::Impl>,
    ) -> bool {
        false
    }
    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        let own = flags.for_self();
        if !own.is_empty() {
            let cell = &self.side().selector_flags;
            cell.set(cell.get() | own);
        }
        let for_parent = flags.for_parent();
        if !for_parent.is_empty() {
            if let Some(parent) = self.parent_node() {
                let cell = &parent.side().selector_flags;
                cell.set(cell.get() | for_parent);
            }
        }
    }
    fn is_link(&self) -> bool {
        self.side().state.intersects(ElementState::VISITED_OR_UNVISITED)
    }
    fn is_html_slot_element(&self) -> bool {
        false
    }
    fn has_id(&self, id: &AtomIdent, case_sensitivity: CaseSensitivity) -> bool {
        self.side()
            .id
            .as_ref()
            .is_some_and(|own| case_sensitivity.eq_atom(own, id))
    }
    fn has_class(&self, name: &AtomIdent, case_sensitivity: CaseSensitivity) -> bool {
        self.side()
            .classes
            .iter()
            .any(|class| case_sensitivity.eq_atom(class, name))
    }
    fn imported_part(&self, _name: &AtomIdent) -> Option<AtomIdent> {
        None
    }
    fn is_part(&self, _name: &AtomIdent) -> bool {
        false
    }
    fn is_empty(&self) -> bool {
        self.node().children.is_empty()
    }
    fn is_root(&self) -> bool {
        self.node().parent == Some(Dom::ROOT)
    }
    fn has_custom_state(&self, _name: &AtomIdent) -> bool {
        false
    }
    fn add_element_unique_hashes(&self, filter: &mut BloomFilter) -> bool {
        each_relevant_element_hash(*self, |hash| filter.insert_hash(hash & BLOOM_HASH_MASK));
        true
    }
}

pub struct Children<'a> {
    parent: H<'a>,
    index: usize,
}

impl<'a> Iterator for Children<'a> {
    type Item = H<'a>;
    fn next(&mut self) -> Option<H<'a>> {
        let id = self.parent.node().children.get(self.index)?;
        self.index += 1;
        Some(self.parent.at(*id))
    }
}

#[allow(unsafe_code)]
impl<'a> TElement for H<'a> {
    type ConcreteNode = H<'a>;
    type TraversalChildrenIterator = Children<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        *self
    }
    fn implicit_scope_for_sheet_in_shadow_root(
        _opaque_host: OpaqueElement,
        _sheet_index: usize,
    ) -> Option<ImplicitScopeRoot> {
        None
    }
    fn traversal_children(&self) -> LayoutIterator<Self::TraversalChildrenIterator> {
        LayoutIterator(Children {
            parent: *self,
            index: 0,
        })
    }
    fn is_html_element(&self) -> bool {
        true
    }
    fn is_mathml_element(&self) -> bool {
        false
    }
    fn is_svg_element(&self) -> bool {
        false
    }
    fn style_attribute(&self) -> Option<ArcBorrow<'_, Locked<PropertyDeclarationBlock>>> {
        self.side().style_attribute.as_ref().map(|a| a.borrow_arc())
    }
    fn animation_rule(
        &self,
        _context: &SharedStyleContext,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        None
    }
    fn transition_rule(
        &self,
        _context: &SharedStyleContext,
    ) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        None
    }
    fn state(&self) -> ElementState {
        self.side().state
    }
    fn has_part_attr(&self) -> bool {
        false
    }
    fn exports_any_part(&self) -> bool {
        false
    }
    fn id(&self) -> Option<&Atom> {
        self.side().id.as_ref()
    }
    fn each_class<F>(&self, mut callback: F)
    where
        F: FnMut(&AtomIdent),
    {
        for class in &self.side().classes {
            callback(AtomIdent::cast(class));
        }
    }
    fn each_custom_state<F>(&self, _callback: F)
    where
        F: FnMut(&AtomIdent),
    {
    }
    fn each_attr_name<F>(&self, mut callback: F)
    where
        F: FnMut(&style::LocalName),
    {
        for (name, _) in &self.element().attrs {
            callback(&GenericAtomIdent(name.local.clone()));
        }
    }
    fn has_dirty_descendants(&self) -> bool {
        self.side().dirty_descendants.load(Ordering::Relaxed)
    }
    fn has_snapshot(&self) -> bool {
        false
    }
    fn handled_snapshot(&self) -> bool {
        self.side().handled_snapshot.load(Ordering::Relaxed)
    }
    unsafe fn set_handled_snapshot(&self) {
        self.side().handled_snapshot.store(true, Ordering::Relaxed);
    }
    unsafe fn set_dirty_descendants(&self) {
        self.side().dirty_descendants.store(true, Ordering::Relaxed);
    }
    unsafe fn unset_dirty_descendants(&self) {
        self.side().dirty_descendants.store(false, Ordering::Relaxed);
    }
    fn store_children_to_process(&self, _n: isize) {
        unimplemented!("only needed for a bottom-up traversal")
    }
    fn did_process_child(&self) -> isize {
        unimplemented!("only needed for a bottom-up traversal")
    }
    unsafe fn ensure_data(&self) -> ElementDataMut<'_> {
        // SAFETY: the traversal has exclusive access to this element's data (module docs).
        let slot = unsafe { &mut *self.side().data.get() };
        if slot.is_none() {
            *slot = Some(ElementDataWrapper::default());
            slot.as_mut().expect("just set").borrow_mut().damage = ALL_DAMAGE;
        }
        slot.as_mut().expect("initialised").borrow_mut()
    }
    unsafe fn clear_data(&self) {
        // SAFETY: as for `ensure_data`.
        unsafe { *self.side().data.get() = None };
    }
    fn has_data(&self) -> bool {
        // SAFETY: a shared read; nothing mutates the slot outside the traversal.
        unsafe { &*self.side().data.get() }.is_some()
    }
    fn borrow_data(&self) -> Option<ElementDataRef<'_>> {
        // SAFETY: as for `has_data`.
        unsafe { &*self.side().data.get() }.as_ref().map(|w| w.borrow())
    }
    fn mutate_data(&self) -> Option<ElementDataMut<'_>> {
        // SAFETY: as for `ensure_data`.
        unsafe { &mut *self.side().data.get() }
            .as_mut()
            .map(|w| w.borrow_mut())
    }
    fn skip_item_display_fixup(&self) -> bool {
        false
    }
    fn may_have_animations(&self) -> bool {
        false
    }
    fn has_animations(&self, _context: &SharedStyleContext) -> bool {
        false
    }
    fn has_css_animations(
        &self,
        _context: &SharedStyleContext,
        _pseudo_element: Option<PseudoElement>,
    ) -> bool {
        false
    }
    fn has_css_transitions(
        &self,
        _context: &SharedStyleContext,
        _pseudo_element: Option<PseudoElement>,
    ) -> bool {
        false
    }
    fn shadow_root(&self) -> Option<<Self::ConcreteNode as TNode>::ConcreteShadowRoot> {
        None
    }
    fn containing_shadow(&self) -> Option<<Self::ConcreteNode as TNode>::ConcreteShadowRoot> {
        None
    }
    fn lang_attr(&self) -> Option<AttrValue> {
        None
    }
    fn match_element_lang(&self, _override_lang: Option<Option<AttrValue>>, _value: &Lang) -> bool {
        false
    }
    fn is_html_document_body_element(&self) -> bool {
        self.element().tag() == "body"
    }
    fn synthesize_presentational_hints_for_legacy_attributes<V>(
        &self,
        _visited_handling: VisitedHandlingMode,
        _hints: &mut V,
    ) where
        V: Push<ApplicableDeclarationBlock>,
    {
        // Blitz maps `width`, `height`, `bgcolor`, `align`, `hidden` and others here, in about
        // 250 lines. The demo document uses none of them.
    }
    fn local_name(&self) -> &LocalName {
        &self.element().name.local
    }
    fn namespace(&self) -> &Namespace {
        &self.element().name.ns
    }
    fn query_container_size(
        &self,
        _display: &style::values::specified::Display,
    ) -> euclid::default::Size2D<Option<Au>> {
        Default::default()
    }
    fn has_selector_flags(&self, flags: ElementSelectorFlags) -> bool {
        self.side().selector_flags.get().contains(flags)
    }
    fn relative_selector_search_direction(&self) -> ElementSelectorFlags {
        ElementSelectorFlags::empty()
    }
    fn get_attr(&self, attr: &style::LocalName, ns: &style::Namespace) -> Option<String> {
        self.element()
            .attrs
            .iter()
            .find(|(name, _)| name.local == attr.0 && name.ns == ns.0)
            .map(|(_, value)| value.clone())
    }
    fn compute_layout_damage(_old: &ComputedValues, _new: &ComputedValues) -> RestyleDamage {
        ALL_DAMAGE
    }
}

struct NoPainters;
impl RegisteredSpeculativePainters for NoPainters {
    fn get(&self, _name: &Atom) -> Option<&dyn RegisteredSpeculativePainter> {
        None
    }
}

/// Font metrics for `ex`, `ch` and similar units. Fixed ratios: the demo uses none of them.
/// Blitz queries fontique and skrifa here (about 130 lines).
#[derive(Debug)]
struct FixedMetrics;
impl FontMetricsProvider for FixedMetrics {
    fn query_font_metrics(
        &self,
        _vertical: bool,
        _font: &Font,
        base_size: CSSPixelLength,
        _flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        FontMetrics {
            x_height: Some(base_size * 0.5),
            zero_advance_measure: Some(base_size * 0.5),
            cap_height: Some(base_size * 0.7),
            ic_width: Some(base_size),
            ascent: base_size * 0.8,
            script_percent_scale_down: None,
            script_script_percent_scale_down: None,
        }
    }
    fn base_size_for_generic(&self, generic: GenericFontFamily) -> Length {
        Length::new(match generic {
            GenericFontFamily::Monospace => 13.0,
            _ => 16.0,
        })
    }
}

/// The traversal driver's callbacks: restyle each element that needs it.
struct RecalcStyle<'a> {
    context: SharedStyleContext<'a>,
    restyled: AtomicUsize,
}

#[allow(unsafe_code)]
impl<'dom> DomTraversal<H<'dom>> for RecalcStyle<'_> {
    fn process_preorder<F: FnMut(H<'dom>)>(
        &self,
        context: &mut StyleContext<H<'dom>>,
        node: H<'dom>,
        note_child: F,
    ) {
        if let Some(element) = node.as_element() {
            // SAFETY: the traversal visits each element once, on this thread.
            let mut data = unsafe { element.ensure_data() };
            let had_styles = data.has_styles();
            recalc_style_at(self, context, element, &mut data, note_child);
            if !had_styles || data.flags.contains(style::data::ElementDataFlags::WAS_RESTYLED) {
                self.restyled.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: as above.
            unsafe { element.unset_dirty_descendants() };
        }
    }
    fn needs_postorder_traversal() -> bool {
        false
    }
    fn process_postorder(&self, _context: &mut StyleContext<H<'dom>>, _node: H<'dom>) {
        unreachable!("no postorder traversal")
    }
    fn shared_context(&self) -> &SharedStyleContext<'_> {
        &self.context
    }
}

/// A document's Stylo state: the stylist with its sheets, and the side table.
pub struct StyloDoc {
    lock: SharedRwLock,
    stylist: Stylist,
    side: Vec<Side>,
    snapshots: SnapshotMap,
    animations: DocumentAnimationSet,
    url: UrlExtraData,
}

impl StyloDoc {
    /// Set up Stylo for `dom` with a `width` x `height` CSS pixel viewport: a device, the
    /// user-agent sheet (Blitz's `default.css`, since Stylo ships none), the document's
    /// `<style>` elements, and the side table.
    pub fn new(dom: &Dom, width: f32, height: f32) -> StyloDoc {
        let lock = SharedRwLock::new();
        let url = UrlExtraData(Arc::new(
            url::Url::parse("about:blank").expect("static url"),
        ));
        let device = Device::new(
            MediaType::screen(),
            QuirksMode::NoQuirks,
            Size2D::new(width, height),
            Size2D::new(width, height),
            Scale::new(1.0),
            Box::new(FixedMetrics),
            ComputedValues::initial_values_with_font_override(Font::initial_values()),
            PrefersColorScheme::Light,
            PointerCapabilities::default(),
            PointerCapabilities::default(),
        );
        let mut doc = StyloDoc {
            stylist: Stylist::new(device, QuirksMode::NoQuirks),
            side: Vec::new(),
            snapshots: SnapshotMap::new(),
            animations: DocumentAnimationSet::default(),
            url,
            lock,
        };
        doc.add_sheet(blitz_dom::DEFAULT_CSS, Origin::UserAgent);
        for style in dom.by_tag("style") {
            doc.add_sheet(&dom.text_content(style), Origin::Author);
        }
        doc.sync(dom);
        doc
    }

    fn add_sheet(&mut self, css: &str, origin: Origin) {
        let sheet = Stylesheet::from_str(
            css,
            self.url.clone(),
            origin,
            Arc::new(self.lock.wrap(MediaList::empty())),
            self.lock.clone(),
            None,
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        );
        self.stylist
            .append_stylesheet(DocumentStyleSheet(Arc::new(sheet)), &self.lock.read());
    }

    /// Bring the side table up to date with the arena: one entry per node, with the interned
    /// id and classes and the element state. New nodes get fresh entries.
    pub fn sync(&mut self, dom: &Dom) {
        while self.side.len() < dom.nodes.len() {
            let node = dom.node(self.side.len() as NodeId);
            let mut side = Side::default();
            if let Some(element) = node.element() {
                side.id = element.attr("id").map(Atom::from);
                side.classes = element.classes().map(Atom::from).collect();
                if element.tag() == "a" && element.attr("href").is_some() {
                    side.state |= ElementState::UNVISITED;
                }
                side.style_attribute = element.attr("style").map(|css| self.parse_inline(css));
            }
            self.side.push(side);
        }
    }

    fn parse_inline(&self, css: &str) -> Arc<Locked<PropertyDeclarationBlock>> {
        Arc::new(self.lock.wrap(parse_style_attribute(
            css,
            &self.url,
            None,
            QuirksMode::NoQuirks,
            CssRuleType::Style,
        )))
    }

    /// The `style` attribute of `node` changed: reparse it, leave a restyle hint on the
    /// element and mark its ancestors so the next traversal reaches it. This is the whole of
    /// incremental restyle for this kind of change; class, id and state changes additionally
    /// need a snapshot of the old values so Stylo can work out which selectors to recheck.
    pub fn style_attribute_changed(&mut self, dom: &Dom, node: NodeId) {
        let css = dom.node(node).element().and_then(|e| e.attr("style"));
        let parsed = css.map(|css| self.parse_inline(css));
        let side = &mut self.side[node as usize];
        side.style_attribute = parsed;
        if let Some(wrapper) = side.data.get_mut() {
            wrapper
                .borrow_mut()
                .hint
                .insert(RestyleHint::RESTYLE_STYLE_ATTRIBUTE);
        }
        let mut current = dom.node(node).parent;
        while let Some(id) = current {
            if self.side[id as usize]
                .dirty_descendants
                .swap(true, Ordering::Relaxed)
            {
                break;
            }
            current = dom.node(id).parent;
        }
    }

    /// Run the style traversal. Returns how many elements were restyled.
    pub fn resolve(&mut self, dom: &Dom) -> usize {
        thread_state::enter(ThreadState::LAYOUT);
        let cx = Cx {
            dom,
            side: &self.side,
            lock: &self.lock,
            links: Cell::new(&[]),
        };
        // One link per node, rebuilt on every call. This is O(nodes) per restyle and exists only
        // to give Stylo its one-word handle without a raw back-pointer in every node.
        let links: Vec<Link> = (0..dom.nodes.len() as NodeId)
            .map(|id| Link { cx: &cx, id })
            .collect();
        cx.links.set(&links);
        let document = H(&links[Dom::ROOT as usize]);
        let root = document
            .first_element_child()
            .expect("document has a root element");
        let guard = self.lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        self.stylist
            .flush(&guards)
            .process_style(root, Some(&self.snapshots));
        let context = SharedStyleContext {
            traversal_flags: TraversalFlags::empty(),
            stylist: &self.stylist,
            options: GLOBAL_STYLE_DATA.options.clone(),
            guards,
            visited_styles_enabled: false,
            animations: self.animations.clone(),
            current_time_for_animations: 0.0,
            snapshot_map: &self.snapshots,
            registered_speculative_painters: &NoPainters,
        };
        let token = RecalcStyle::pre_traverse(root, &context);
        let traversal = RecalcStyle {
            context,
            restyled: AtomicUsize::new(0),
        };
        if token.should_traverse() {
            style::driver::traverse_dom(&traversal, token, None);
        }
        let restyled = traversal.restyled.load(Ordering::Relaxed);
        drop(traversal);
        self.stylist.rule_tree().maybe_gc();
        thread_state::exit(ThreadState::LAYOUT);
        restyled
    }

    /// Read Stylo's computed values out into what the box builder and painter use.
    pub fn styles(&mut self, dom: &Dom) -> Styles {
        let mut styles: Styles = Vec::with_capacity(dom.nodes.len());
        for node in &dom.nodes {
            let Some(element) = node.element() else {
                styles.push(None);
                continue;
            };
            let computed = self.side[node.id as usize]
                .data
                .get_mut()
                .as_ref()
                .and_then(|wrapper| wrapper.borrow().styles.get_primary().cloned());
            styles.push(Some(match computed {
                Some(cv) => resolved(&cv, element.tag() == "canvas"),
                // Not reached by the traversal: inside a `display: none` subtree.
                None => Resolved {
                    display: Display::None,
                    ..Resolved::default()
                },
            }));
        }
        styles
    }
}

fn rgba(color: AbsoluteColor) -> [u8; 4] {
    let srgb = color.to_color_space(style::color::ColorSpace::Srgb);
    let c = srgb.raw_components();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(c[0]), byte(c[1]), byte(c[2]), byte(c[3])]
}

fn resolved(cv: &ComputedValues, leaf: bool) -> Resolved {
    use style::values::computed::font::LineHeight;
    use style::values::computed::TextDecorationLine;
    use style::values::specified::box_::{DisplayInside, DisplayOutside};
    use style::values::specified::BorderStyle;

    let display = cv.clone_display();
    let color = cv.clone_color();
    let font = cv.get_font();
    let border = cv.get_border();
    let font_size = font.font_size.used_size.0.px();
    Resolved {
        display: if display.is_none() {
            Display::None
        } else if display.outside() == DisplayOutside::Inline
            && display.inside() == DisplayInside::Flow
        {
            Display::Inline
        } else {
            Display::Block
        },
        taffy: taffy_style(cv),
        color: rgba(color),
        background: rgba(
            cv.get_background()
                .background_color
                .resolve_to_absolute(&color),
        ),
        border_color: rgba(border.border_top_color.resolve_to_absolute(&color)),
        border_dashed: border.border_top_style == BorderStyle::Dashed,
        border_radius: border
            .border_top_left_radius
            .0
            .width
            .0
            .resolve(Length::new(0.0))
            .px(),
        font_size,
        bold: font.font_weight.value() >= 600.0,
        monospace: {
            let family = font.font_family.to_css_string();
            family.contains("monospace") || family.contains("Menlo")
        },
        underline: cv
            .clone_text_decoration_line()
            .contains(TextDecorationLine::UNDERLINE),
        line_height: match font.line_height {
            LineHeight::Normal => None,
            LineHeight::Number(n) => Some(n.0),
            LineHeight::Length(l) => Some(l.0.px() / font_size),
        },
        leaf,
    }
}

/// `stylo_taffy` converts computed values to `taffy::Style<Atom>`; `TaffyTree` wants
/// `taffy::Style<String>`. The two differ only in the grid fields that carry line and area
/// names, which the spike does not use, so the rest is copied across. A production version
/// would implement Taffy's style traits on the computed values (as `stylo_taffy` also offers)
/// and not copy at all.
fn taffy_style(cv: &ComputedValues) -> taffy::Style {
    let s = stylo_taffy::to_taffy_style(cv);
    taffy::Style {
        display: s.display,
        item_is_table: s.item_is_table,
        item_is_replaced: s.item_is_replaced,
        box_sizing: s.box_sizing,
        direction: s.direction,
        overflow: s.overflow,
        scrollbar_width: s.scrollbar_width,
        position: s.position,
        inset: s.inset,
        size: s.size,
        min_size: s.min_size,
        max_size: s.max_size,
        aspect_ratio: s.aspect_ratio,
        margin: s.margin,
        padding: s.padding,
        border: s.border,
        align_items: s.align_items,
        align_self: s.align_self,
        justify_items: s.justify_items,
        justify_self: s.justify_self,
        align_content: s.align_content,
        justify_content: s.justify_content,
        gap: s.gap,
        text_align: s.text_align,
        flex_direction: s.flex_direction,
        flex_wrap: s.flex_wrap,
        flex_basis: s.flex_basis,
        flex_grow: s.flex_grow,
        flex_shrink: s.flex_shrink,
        ..taffy::Style::default()
    }
}
