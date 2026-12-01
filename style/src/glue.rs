//! Stylo embedded on `edom_core::Tree`.
//!
//! The tree knows nothing about Stylo. Everything Stylo needs per element (its `ElementData`,
//! the dirty-descendants bit, selector flags, the interned name, id and classes, the parsed
//! `style` attribute) lives in a side table indexed by node id and owned by [`Stylo`], together
//! with the computed style read out after each traversal.
//!
//! Ported from the spike (`experiments/style-spike/src/mini/stylo_glue.rs`), whose trait
//! surface was cut down from blitz-dom 0.3.0-beta.4 `src/stylo.rs` (MIT OR Apache-2.0). No
//! presentational hints, no pseudo-elements, no animations, no shadow DOM.
//!
//! # `unsafe` in this module
//!
//! 1. **`unsafe impl Sync for Side`.** Stylo's `ElementDataWrapper` holds its data in an
//!    `UnsafeCell` and is therefore not `Sync`, but Stylo's traits hand out shared element
//!    handles and mutate the data through them (`ensure_data`, `mutate_data`). The traversal
//!    is driven sequentially (no rayon pool is passed to `traverse_dom`), so only one thread
//!    ever touches a `Side` while shared references to it exist. In debug builds the wrapper
//!    additionally checks its borrows at run time.
//! 2. **The context pointer in [`H::cx`].** Stylo requires the element handle to be exactly
//!    one word (`StyleSharingCache::new` asserts the size of its entries), so a handle cannot
//!    carry a reference to the tree next to the node id. The handle is the node id, and the
//!    tree, the side table and the lock are reached through a thread-local pointer to a
//!    [`Cx`] that [`Scope`] sets for the duration of one `resolve` call and clears when it
//!    ends, also on unwind. A handle used outside a scope panics; it never dereferences a
//!    stale pointer.
//! 3. **`unsafe fn`s of `TElement`** (`ensure_data`, `clear_data`, `set_dirty_descendants`,
//!    `unset_dirty_descendants`, `set_handled_snapshot`). Stylo declares them `unsafe`; the
//!    implementations here are atomics and the wrapper's own checked borrows, and contain no
//!    unsafe operations themselves.

use std::cell::Cell;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use app_units::Au;
use edom_core::{ElementData as TreeElement, Node, NodeId, NodeKind, Tree, TreeChange};
use euclid::{Scale, Size2D};
use markup5ever::{LocalName, LocalNameStaticSet, Namespace, NamespaceStaticSet};
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::{BloomFilter, BLOOM_HASH_MASK};
use selectors::matching::{ElementSelectorFlags, MatchingContext, QuirksMode, VisitedHandlingMode};
use selectors::sink::Push;
use selectors::OpaqueElement;
use style::animation::DocumentAnimationSet;
use style::applicable_declarations::ApplicableDeclarationBlock;
use style::attr::{AttrIdentifier, AttrValue as SnapshotAttrValue};
use style::bloom::each_relevant_element_hash;
use style::color::AbsoluteColor;
use style::context::{
    RegisteredSpeculativePainter, RegisteredSpeculativePainters, SharedStyleContext, StyleContext,
};
use style::data::{ElementData, ElementDataMut, ElementDataRef, ElementDataWrapper};
use style::device::servo::FontMetricsProvider;
use style::device::Device;
use style::dom::{LayoutIterator, NodeInfo, OpaqueNode, TDocument, TElement, TNode, TShadowRoot};
use style::font_metrics::FontMetrics;
use style::global_style_data::GLOBAL_STYLE_DATA;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::media_queries::{MediaList, MediaType};
use style::properties::style_structs::Font;
use style::properties::{parse_style_attribute, ComputedValues, PropertyDeclarationBlock};
use style::queries::values::PrefersColorScheme;
use style::selector_parser::{
    AttrValue, Lang, NonTSPseudoClass, PseudoElement, RestyleDamage, SelectorImpl,
    ServoElementSnapshot, SnapshotMap,
};
use style::servo::media_features::PointerCapabilities;
use style::servo_arc::{Arc, ArcBorrow};
use style::shared_lock::{Locked, SharedRwLock, StylesheetGuards};
use style::stylesheets::scope_rule::ImplicitScopeRoot;
use style::stylesheets::{
    AllowImportRules, CssRuleType, DocumentStyleSheet, Origin as StyloOrigin, Stylesheet,
    UrlExtraData,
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

use crate::computed::{ComputedStyle, Display, LineHeight, Rgba, TextAlign};
use crate::Origin;

/// Every bit of layout damage: a restyled element's box is simply rebuilt.
const ALL_DAMAGE: RestyleDamage = RestyleDamage::from_bits_retain(0b_0000_0000_1110_1111);

/// Stylo's per-element state, kept beside the tree.
struct Side {
    data: ElementDataWrapper,
    /// Whether Stylo has asked for `data` (`ensure_data`) since it was last cleared.
    has_data: AtomicBool,
    dirty_descendants: AtomicBool,
    has_snapshot: AtomicBool,
    handled_snapshot: AtomicBool,
    /// `ElementSelectorFlags` bits.
    selector_flags: AtomicUsize,
    local_name: LocalName,
    id: Option<Atom>,
    classes: Vec<Atom>,
    style_attribute: Option<Arc<Locked<PropertyDeclarationBlock>>>,
    state: ElementState,
    /// Read out of `data` after the traversal that last restyled the element.
    computed: Option<ComputedStyle>,
}

// SAFETY: see the module documentation, item 1. The style traversal runs on one thread, and
// outside a traversal a `Side` is only reached through `&mut Stylo` or `&Stylo`.
#[allow(unsafe_code)]
unsafe impl Sync for Side {}

/// What a handle needs to navigate: the tree, the side table, the lock and the element the
/// document being styled is rooted at.
struct Cx<'a> {
    tree: &'a Tree,
    side: &'a [Option<Box<Side>>],
    lock: &'a SharedRwLock,
    root: NodeId,
}

thread_local! {
    /// The context of the `resolve` call running on this thread, or null. See [`Scope`].
    static CX: Cell<*const ()> = const { Cell::new(std::ptr::null()) };
}

/// Makes a [`Cx`] the thread's current context until dropped.
struct Scope<'a> {
    previous: *const (),
    _cx: PhantomData<&'a Cx<'a>>,
}

impl<'a> Scope<'a> {
    fn enter(cx: &'a Cx<'a>) -> Scope<'a> {
        let previous = CX.replace(std::ptr::from_ref(cx).cast());
        Scope {
            previous,
            _cx: PhantomData,
        }
    }
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        CX.set(self.previous);
    }
}

/// The handle Stylo's traits are implemented on: a node id. One word, as Stylo requires.
#[derive(Clone, Copy)]
struct H<'a>(NodeId, PhantomData<&'a ()>);

const _: () = assert!(std::mem::size_of::<H<'static>>() == std::mem::size_of::<usize>());

impl<'a> H<'a> {
    fn new(id: NodeId) -> H<'a> {
        H(id, PhantomData)
    }

    #[allow(unsafe_code)]
    fn cx(&self) -> &'a Cx<'a> {
        let pointer = CX.get().cast::<Cx<'a>>();
        assert!(
            !pointer.is_null(),
            "a style handle was used outside a resolve"
        );
        // SAFETY: see the module documentation, item 2. A non-null pointer was stored by
        // `Scope::enter` from a live `&Cx`, and the `Scope` that stored it borrows that `Cx`
        // and resets the pointer when it is dropped, so the `Cx` is alive here. Handles are
        // only created by `Stylo::resolve` inside such a scope and by navigation from other
        // handles, and none is kept after the scope ends.
        unsafe { &*pointer }
    }

    fn node(&self) -> &'a Node {
        self.cx()
            .tree
            .node(self.0)
            .expect("a handle names a live node")
    }

    fn side(&self) -> &'a Side {
        self.cx().side[self.0 as usize]
            .as_deref()
            .expect("an element in the document has a side entry")
    }

    fn element(&self) -> &'a TreeElement {
        self.node().element().expect("not an element")
    }

    fn is_document(&self) -> bool {
        self.0 == Tree::ROOT
    }

    /// The parent as Stylo sees it: the styled root's parent is the document.
    fn parent(&self) -> Option<H<'a>> {
        if self.is_document() {
            return None;
        }
        if self.0 == self.cx().root {
            return Some(H::new(Tree::ROOT));
        }
        self.node().parent().map(H::new)
    }

    fn children(&self) -> &'a [NodeId] {
        if self.is_document() {
            // The document's only child is the styled root.
            return std::slice::from_ref(&self.cx().root);
        }
        self.node().children()
    }

    fn sibling(&self, delta: isize) -> Option<H<'a>> {
        if self.is_document() || self.0 == self.cx().root {
            return None;
        }
        let siblings = self.parent()?.children();
        let index = siblings.iter().position(|c| *c == self.0)? as isize + delta;
        usize::try_from(index)
            .ok()
            .and_then(|i| siblings.get(i))
            .map(|id| H::new(*id))
    }

    fn selector_flags(&self) -> ElementSelectorFlags {
        ElementSelectorFlags::from_bits_retain(self.side().selector_flags.load(Ordering::Relaxed))
    }
}

impl PartialEq for H<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for H<'_> {}
impl Hash for H<'_> {
    fn hash<S: Hasher>(&self, state: &mut S) {
        state.write_u64(self.0);
    }
}
impl fmt::Debug for H<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node {}", self.0)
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
        self.cx().lock
    }
}

impl NodeInfo for H<'_> {
    fn is_element(&self) -> bool {
        !self.is_document() && matches!(self.node().kind(), NodeKind::Element(_))
    }
    fn is_text_node(&self) -> bool {
        !self.is_document() && matches!(self.node().kind(), NodeKind::Text(_))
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
        self.parent()
    }
    fn first_child(&self) -> Option<Self> {
        self.children().first().map(|id| H::new(*id))
    }
    fn last_child(&self) -> Option<Self> {
        self.children().last().map(|id| H::new(*id))
    }
    fn prev_sibling(&self) -> Option<Self> {
        self.sibling(-1)
    }
    fn next_sibling(&self) -> Option<Self> {
        self.sibling(1)
    }
    fn owner_doc(&self) -> Self::ConcreteDocument {
        H::new(Tree::ROOT)
    }
    fn is_in_document(&self) -> bool {
        true
    }
    fn traversal_parent(&self) -> Option<Self::ConcreteElement> {
        self.parent().and_then(|node| node.as_element())
    }
    fn opaque(&self) -> OpaqueNode {
        OpaqueNode(self.0 as usize)
    }
    fn debug_id(self) -> usize {
        self.0 as usize
    }
    fn as_element(&self) -> Option<Self::ConcreteElement> {
        self.is_element().then_some(*self)
    }
    fn as_document(&self) -> Option<Self::ConcreteDocument> {
        self.is_document().then_some(*self)
    }
    fn as_shadow_root(&self) -> Option<Self::ConcreteShadowRoot> {
        None
    }
}

/// The namespace every element is in.
fn html_namespace() -> &'static Namespace {
    static HTML: OnceLock<Namespace> = OnceLock::new();
    HTML.get_or_init(|| markup5ever::ns!(html))
}

impl selectors::Element for H<'_> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        // An identity token, not a pointer anyone dereferences.
        let token = NonNull::new((self.0 as usize).wrapping_add(1) as *mut ()).expect("non-zero");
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
        self.children()
            .iter()
            .map(|id| H::new(*id))
            .find(|child| child.is_element())
    }
    fn is_html_element_in_html_document(&self) -> bool {
        true
    }
    fn has_local_name(&self, local_name: &LocalName) -> bool {
        self.is_element() && self.side().local_name == *local_name
    }
    fn has_namespace(&self, ns: &Namespace) -> bool {
        html_namespace() == ns
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.side().local_name == other.side().local_name
    }
    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&GenericAtomIdent<NamespaceStaticSet>>,
        local_name: &GenericAtomIdent<LocalNameStaticSet>,
        operation: &AttrSelectorOperation<&AtomString>,
    ) -> bool {
        // Attributes are in no namespace.
        let namespace_matches = match ns {
            NamespaceConstraint::Any => true,
            NamespaceConstraint::Specific(ns) => ns.0.is_empty(),
        };
        namespace_matches
            && self
                .element()
                .attr(&local_name.0)
                .is_some_and(|value| operation.eval_str(value))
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
            self.side()
                .selector_flags
                .fetch_or(own.bits(), Ordering::Relaxed);
        }
        let for_parent = flags.for_parent();
        if !for_parent.is_empty() {
            if let Some(parent) = TNode::traversal_parent(self) {
                parent
                    .side()
                    .selector_flags
                    .fetch_or(for_parent.bits(), Ordering::Relaxed);
            }
        }
    }
    fn is_link(&self) -> bool {
        self.side()
            .state
            .intersects(ElementState::VISITED_OR_UNVISITED)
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
        self.children().is_empty()
    }
    fn is_root(&self) -> bool {
        self.0 == self.cx().root
    }
    fn has_custom_state(&self, _name: &AtomIdent) -> bool {
        false
    }
    fn add_element_unique_hashes(&self, filter: &mut BloomFilter) -> bool {
        each_relevant_element_hash(*self, |hash| filter.insert_hash(hash & BLOOM_HASH_MASK));
        true
    }
}

struct Children<'a> {
    ids: std::slice::Iter<'a, NodeId>,
}

impl<'a> Iterator for Children<'a> {
    type Item = H<'a>;
    fn next(&mut self) -> Option<H<'a>> {
        self.ids.next().map(|id| H::new(*id))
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
            ids: self.children().iter(),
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
        for (name, _) in self.element().attrs() {
            callback(&GenericAtomIdent(LocalName::from(name)));
        }
    }
    fn has_dirty_descendants(&self) -> bool {
        self.side().dirty_descendants.load(Ordering::Relaxed)
    }
    fn has_snapshot(&self) -> bool {
        self.side().has_snapshot.load(Ordering::Relaxed)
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
        self.side()
            .dirty_descendants
            .store(false, Ordering::Relaxed);
    }
    fn store_children_to_process(&self, _n: isize) {
        unimplemented!("only needed for a bottom-up traversal")
    }
    fn did_process_child(&self) -> isize {
        unimplemented!("only needed for a bottom-up traversal")
    }
    unsafe fn ensure_data(&self) -> ElementDataMut<'_> {
        let side = self.side();
        let mut data = side.data.borrow_mut();
        if !side.has_data.swap(true, Ordering::Relaxed) {
            data.damage = ALL_DAMAGE;
        }
        data
    }
    unsafe fn clear_data(&self) {
        let side = self.side();
        *side.data.borrow_mut() = ElementData::default();
        side.has_data.store(false, Ordering::Relaxed);
    }
    fn has_data(&self) -> bool {
        self.side().has_data.load(Ordering::Relaxed)
    }
    fn borrow_data(&self) -> Option<ElementDataRef<'_>> {
        let side = self.side();
        side.has_data
            .load(Ordering::Relaxed)
            .then(|| side.data.borrow())
    }
    fn mutate_data(&self) -> Option<ElementDataMut<'_>> {
        let side = self.side();
        side.has_data
            .load(Ordering::Relaxed)
            .then(|| side.data.borrow_mut())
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
        self.element().local_name() == "body"
    }
    fn synthesize_presentational_hints_for_legacy_attributes<V>(
        &self,
        _visited_handling: VisitedHandlingMode,
        _hints: &mut V,
    ) where
        V: Push<ApplicableDeclarationBlock>,
    {
        // `width`, `height`, `bgcolor`, `align` and the like are not mapped to style.
    }
    fn local_name(&self) -> &LocalName {
        &self.side().local_name
    }
    fn namespace(&self) -> &Namespace {
        html_namespace()
    }
    fn query_container_size(
        &self,
        _display: &style::values::specified::Display,
    ) -> euclid::default::Size2D<Option<Au>> {
        Default::default()
    }
    fn has_selector_flags(&self, flags: ElementSelectorFlags) -> bool {
        self.selector_flags().contains(flags)
    }
    fn relative_selector_search_direction(&self) -> ElementSelectorFlags {
        ElementSelectorFlags::empty()
    }
    fn get_attr(&self, attr: &style::LocalName, ns: &style::Namespace) -> Option<String> {
        if !ns.0.is_empty() {
            return None;
        }
        self.element().attr(&attr.0).map(str::to_owned)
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

/// Font metrics for `ex`, `ch` and similar units, as fixed ratios of the font size. Sheets
/// that need exact character widths should use a length the embedder provides (the engine
/// sets `--cell`).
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
            zero_advance_measure: Some(base_size * 0.6),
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

/// The traversal driver's callbacks: restyle each element that needs it and note which were.
struct RecalcStyle<'a> {
    context: SharedStyleContext<'a>,
    restyled: Mutex<Vec<NodeId>>,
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
            // SAFETY: `ensure_data` is unsafe because it must not race; the traversal visits
            // each element once, on this thread (module documentation, item 3).
            let mut data = unsafe { element.ensure_data() };
            let had_styles = data.has_styles();
            recalc_style_at(self, context, element, &mut data, note_child);
            if !had_styles || data.is_restyle() {
                self.restyled
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(element.0);
            }
            // The flags describe this traversal only; without this the next traversal would
            // count the element again on its way to a dirty descendant.
            data.clear_restyle_flags_and_damage();
            drop(data);
            // SAFETY: an atomic store; unsafe only because the trait declares it so.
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

/// One document's Stylo state: the stylist with its sheets, and the side table.
pub(crate) struct Stylo {
    lock: SharedRwLock,
    stylist: Stylist,
    sheets: Vec<(Origin, DocumentStyleSheet)>,
    /// Indexed by node id; `Some` for the elements of the document being styled.
    side: Vec<Option<Box<Side>>>,
    snapshots: SnapshotMap,
    animations: DocumentAnimationSet,
    url: UrlExtraData,
    viewport: (f32, f32),
}

fn device(width: f32, height: f32) -> Device {
    Device::new(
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
    )
}

impl Stylo {
    pub(crate) fn new(width: f32, height: f32) -> Stylo {
        let lock = SharedRwLock::new();
        let url = UrlExtraData(Arc::new(
            url::Url::parse("about:blank").expect("static url"),
        ));
        Stylo {
            stylist: Stylist::new(device(width, height), QuirksMode::NoQuirks),
            sheets: Vec::new(),
            side: Vec::new(),
            snapshots: SnapshotMap::new(),
            animations: DocumentAnimationSet::default(),
            url,
            lock,
            viewport: (width, height),
        }
    }

    pub(crate) fn add_stylesheet(&mut self, css: &str, origin: Origin) {
        let sheet = Stylesheet::from_str(
            css,
            self.url.clone(),
            match origin {
                Origin::UserAgent => StyloOrigin::UserAgent,
                Origin::Author => StyloOrigin::Author,
            },
            Arc::new(self.lock.wrap(MediaList::empty())),
            self.lock.clone(),
            None,
            None,
            QuirksMode::NoQuirks,
            AllowImportRules::Yes,
        );
        let sheet = DocumentStyleSheet(Arc::new(sheet));
        self.stylist
            .append_stylesheet(sheet.clone(), &self.lock.read());
        self.sheets.push((origin, sheet));
    }

    pub(crate) fn clear_stylesheets(&mut self, origin: Origin) {
        let guard = self.lock.read();
        let stylist = &mut self.stylist;
        self.sheets.retain(|(sheet_origin, sheet)| {
            if *sheet_origin == origin {
                stylist.remove_stylesheet(sheet.clone(), &guard);
                false
            } else {
                true
            }
        });
    }

    /// Returns whether the size changed.
    pub(crate) fn set_viewport(&mut self, width: f32, height: f32) -> bool {
        if self.viewport == (width, height) {
            return false;
        }
        self.viewport = (width, height);
        let guard = self.lock.read();
        let guards = StylesheetGuards {
            author: &guard,
            ua_or_user: &guard,
        };
        self.stylist.set_device(device(width, height), &guards);
        true
    }

    pub(crate) fn style(&self, node: NodeId) -> Option<&ComputedStyle> {
        self.side
            .get(usize::try_from(node).ok()?)?
            .as_deref()?
            .computed
            .as_ref()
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

    fn new_side(&self, element: &TreeElement) -> Box<Side> {
        let mut state = ElementState::empty();
        if element.local_name() == "a" && element.attr("href").is_some() {
            state |= ElementState::UNVISITED;
        }
        Box::new(Side {
            data: ElementDataWrapper::default(),
            has_data: AtomicBool::new(false),
            dirty_descendants: AtomicBool::new(false),
            has_snapshot: AtomicBool::new(false),
            handled_snapshot: AtomicBool::new(false),
            selector_flags: AtomicUsize::new(0),
            local_name: LocalName::from(element.local_name()),
            id: element.id().map(Atom::from),
            classes: element.classes().map(Atom::from).collect(),
            style_attribute: element.attr("style").map(|css| self.parse_inline(css)),
            state,
            computed: None,
        })
    }

    fn side_of(&self, node: NodeId) -> Option<&Side> {
        self.side.get(node as usize)?.as_deref()
    }

    /// Give every element at or below `node` a fresh side entry.
    fn add_sides(&mut self, tree: &Tree, node: NodeId) {
        let bound = tree.id_bound() as usize;
        if self.side.len() < bound {
            self.side.resize_with(bound, || None);
        }
        for id in tree.descendants(node) {
            if let Some(element) = tree.element(id) {
                self.side[id as usize] = Some(self.new_side(element));
            }
        }
    }

    /// Forget everything and start over for the document rooted at `root`.
    pub(crate) fn reset(&mut self, tree: &Tree, root: NodeId) {
        self.side.clear();
        self.snapshots.clear();
        self.add_sides(tree, root);
    }

    /// Set the dirty-descendants bit on `node` and its ancestors up to the document's root,
    /// so the next traversal reaches below `node`.
    fn mark_dirty_from(&self, tree: &Tree, root: NodeId, node: NodeId) {
        let mut current = Some(node);
        while let Some(id) = current {
            let Some(side) = self.side_of(id) else {
                break;
            };
            if side.dirty_descendants.swap(true, Ordering::Relaxed) || id == root {
                break;
            }
            current = tree.node(id).and_then(Node::parent);
        }
    }

    /// Leave `hint` on a styled element and make sure the traversal reaches it.
    fn hint(&self, tree: &Tree, root: NodeId, node: NodeId, hint: RestyleHint) {
        let Some(side) = self.side_of(node) else {
            return;
        };
        if side.has_data.load(Ordering::Relaxed) {
            side.data.borrow_mut().hint.insert(hint);
        }
        if node != root {
            if let Some(parent) = tree.node(node).and_then(Node::parent) {
                self.mark_dirty_from(tree, root, parent);
            }
        }
    }

    /// A child was added to or removed from `parent`. Selectors that depend on an element's
    /// position among its siblings (`:first-child`, `:nth-child`, `+`, `~`, `:empty`) leave
    /// flags on the parent when they are tried; if there are any, the parent's subtree is
    /// restyled. Without them only the new child needs styling, which the dirty bit gets it.
    fn children_changed(&self, tree: &Tree, root: NodeId, parent: NodeId) {
        let Some(side) = self.side_of(parent) else {
            return;
        };
        if side.selector_flags.load(Ordering::Relaxed) != 0 {
            self.hint(tree, root, parent, RestyleHint::restyle_subtree());
        }
        self.mark_dirty_from(tree, root, parent);
    }

    /// Take in the journal entries since the last update. Returns whether a traversal is
    /// needed.
    pub(crate) fn note_changes(
        &mut self,
        tree: &Tree,
        root: NodeId,
        changes: &[&TreeChange],
    ) -> bool {
        let mut dirty = false;
        // Structure first, oldest to newest, so side entries exist for what is in the tree.
        for change in changes {
            match change {
                TreeChange::Inserted { node, parent } => {
                    let in_document = self.side_of(*parent).is_some() && tree.node(*node).is_some();
                    if in_document && tree.node(*node).and_then(Node::parent) == Some(*parent) {
                        self.add_sides(tree, *node);
                        self.children_changed(tree, root, *parent);
                        dirty = true;
                    }
                }
                TreeChange::Removed {
                    node: _,
                    parent,
                    nodes,
                } => {
                    let mut any = false;
                    for id in nodes {
                        if let Some(slot) = self.side.get_mut(*id as usize) {
                            any |= slot.take().is_some();
                        }
                        self.snapshots.remove(&OpaqueNode(*id as usize));
                    }
                    if any && tree.node(*parent).is_some() {
                        self.children_changed(tree, root, *parent);
                        dirty = true;
                    }
                }
                TreeChange::Attr { .. } | TreeChange::Text { .. } => {}
            }
        }
        // Attributes newest to oldest: a snapshot must hold an element's attributes as they
        // were before the first change since the last traversal, and each entry carries the
        // value before it, so walking backwards from the present ends at that state.
        for change in changes.iter().rev() {
            let TreeChange::Attr { node, name, old } = change else {
                continue;
            };
            let Some(element) = tree.element(*node) else {
                continue;
            };
            if self.side_of(*node).is_none() {
                continue;
            }
            dirty = true;
            if name == "style" {
                let parsed = element.attr("style").map(|css| self.parse_inline(css));
                self.side[*node as usize]
                    .as_mut()
                    .expect("checked")
                    .style_attribute = parsed;
                self.hint(tree, root, *node, RestyleHint::RESTYLE_STYLE_ATTRIBUTE);
                continue;
            }
            self.snapshot(tree, root, *node, element, name, old.as_deref());
            let side = self.side[*node as usize].as_mut().expect("checked");
            side.id = element.id().map(Atom::from);
            side.classes = element.classes().map(Atom::from).collect();
            let link = element.local_name() == "a" && element.attr("href").is_some();
            side.state.set(ElementState::UNVISITED, link);
        }
        dirty
    }

    /// Record what element `node` looked like before attribute `name` changed from `old`, so
    /// Stylo can work out which selectors match differently now.
    fn snapshot(
        &mut self,
        tree: &Tree,
        root: NodeId,
        node: NodeId,
        element: &TreeElement,
        name: &str,
        old: Option<&str>,
    ) {
        let side = self.side_of(node).expect("checked by the caller");
        // An element that was never styled has no earlier matches to compare with; it is
        // styled from scratch when the traversal gets to it.
        let styled = side.has_data.load(Ordering::Relaxed) && side.data.borrow().has_styles();
        if !styled {
            if node != root {
                if let Some(parent) = tree.node(node).and_then(Node::parent) {
                    self.mark_dirty_from(tree, root, parent);
                }
            }
            return;
        }
        let state = side.state;
        side.has_snapshot.store(true, Ordering::Relaxed);
        side.handled_snapshot.store(false, Ordering::Relaxed);
        let snapshot = self
            .snapshots
            .entry(OpaqueNode(node as usize))
            .or_insert_with(|| ServoElementSnapshot {
                state: Some(state),
                attrs: Some(
                    element
                        .attrs()
                        .map(|(name, value)| (attr_identifier(name), attr_value(name, value)))
                        .collect(),
                ),
                changed_attrs: Vec::new(),
                class_changed: false,
                id_changed: false,
                other_attributes_changed: false,
            });
        // The link state follows the `href` attribute.
        if name == "href" && element.local_name() == "a" {
            let mut before = state;
            before.set(ElementState::UNVISITED, old.is_some());
            snapshot.state = Some(before);
        }
        let attrs = snapshot.attrs.get_or_insert_with(Vec::new);
        attrs.retain(|(ident, _)| *ident.local_name.0 != *name);
        if let Some(old) = old {
            attrs.push((attr_identifier(name), attr_value(name, old)));
        }
        let changed = GenericAtomIdent(LocalName::from(name));
        if !snapshot.changed_attrs.contains(&changed) {
            snapshot.changed_attrs.push(changed);
        }
        match name {
            "class" => snapshot.class_changed = true,
            "id" => snapshot.id_changed = true,
            _ => snapshot.other_attributes_changed = true,
        }
        if node != root {
            if let Some(parent) = tree.node(node).and_then(Node::parent) {
                self.mark_dirty_from(tree, root, parent);
            }
        }
    }

    /// Run the style traversal over the document rooted at `root`, and read the computed
    /// style of every restyled element out into its side entry. `restyled` receives their
    /// ids in document order.
    pub(crate) fn resolve(&mut self, tree: &Tree, root: NodeId, restyled: &mut Vec<NodeId>) {
        if tree.element(root).is_none() || self.side_of(root).is_none() {
            return;
        }
        thread_state::enter(ThreadState::LAYOUT);
        {
            let cx = Cx {
                tree,
                side: &self.side,
                lock: &self.lock,
                root,
            };
            let _scope = Scope::enter(&cx);
            let root_element = H::new(root);
            let guard = self.lock.read();
            let guards = StylesheetGuards {
                author: &guard,
                ua_or_user: &guard,
            };
            self.stylist
                .flush(&guards)
                .process_style(root_element, Some(&self.snapshots));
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
            let token = RecalcStyle::pre_traverse(root_element, &context);
            let traversal = RecalcStyle {
                context,
                restyled: Mutex::new(Vec::new()),
            };
            if token.should_traverse() {
                // No thread pool: the traversal is sequential, on this thread.
                style::driver::traverse_dom(&traversal, token, None);
            }
            *restyled = traversal
                .restyled
                .into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        for opaque in self.snapshots.keys() {
            if let Some(side) = self.side.get(opaque.0).and_then(Option::as_deref) {
                side.has_snapshot.store(false, Ordering::Relaxed);
            }
        }
        self.snapshots.clear();
        for id in restyled.iter() {
            let Some(side) = self.side[*id as usize].as_mut() else {
                continue;
            };
            side.computed = side
                .data
                .borrow()
                .styles
                .get_primary()
                .map(|values| computed(values));
        }
        self.stylist.rule_tree().maybe_gc();
        thread_state::exit(ThreadState::LAYOUT);
    }
}

fn attr_identifier(name: &str) -> AttrIdentifier {
    AttrIdentifier {
        local_name: GenericAtomIdent(LocalName::from(name)),
        name: GenericAtomIdent(LocalName::from(name)),
        namespace: GenericAtomIdent(markup5ever::ns!()),
        prefix: None,
    }
}

fn attr_value(name: &str, value: &str) -> SnapshotAttrValue {
    match name {
        "id" => SnapshotAttrValue::Atom(Atom::from(value)),
        "class" => SnapshotAttrValue::TokenList(
            OnceLock::from(value.to_owned()),
            value.split_ascii_whitespace().map(Atom::from).collect(),
        ),
        _ => SnapshotAttrValue::String(value.to_owned()),
    }
}

fn rgba(color: AbsoluteColor) -> Rgba {
    let srgb = color.to_color_space(style::color::ColorSpace::Srgb);
    let c = srgb.raw_components();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(c[0]), byte(c[1]), byte(c[2]), byte(c[3])]
}

/// Read Stylo's computed values out into the plain struct the rest of edom uses.
fn computed(cv: &ComputedValues) -> ComputedStyle {
    use style::computed_values::text_wrap_mode::T as WrapMode;
    use style::computed_values::white_space_collapse::T as Collapse;
    use style::values::computed::font::{FontStyle, LineHeight as StyloLineHeight};
    use style::values::computed::{TextAlign as StyloTextAlign, TextDecorationLine};
    use style::values::generics::color::GenericCaretColor;
    use style::values::generics::color::GenericColorOrAuto;
    use style::values::specified::box_::{DisplayInside, DisplayOutside};

    let display = cv.clone_display();
    let color = cv.clone_color();
    let font = cv.get_font();
    let border = cv.get_border();
    let font_size = font.font_size.used_size.0.px();
    let layout = taffy_style(cv);
    let clip = layout.overflow.x != taffy::Overflow::Visible
        || layout.overflow.y != taffy::Overflow::Visible;
    let GenericCaretColor(caret) = cv.clone_caret_color();
    ComputedStyle {
        display: if display.is_none() {
            Display::None
        } else if display.outside() == DisplayOutside::Inline
            && display.inside() == DisplayInside::Flow
        {
            Display::Inline
        } else {
            Display::Block
        },
        layout,
        color: rgba(color),
        background: rgba(
            cv.get_background()
                .background_color
                .resolve_to_absolute(&color),
        ),
        border_color: [
            rgba(border.border_top_color.resolve_to_absolute(&color)),
            rgba(border.border_right_color.resolve_to_absolute(&color)),
            rgba(border.border_bottom_color.resolve_to_absolute(&color)),
            rgba(border.border_left_color.resolve_to_absolute(&color)),
        ],
        border_radius: border
            .border_top_left_radius
            .0
            .width
            .0
            .resolve(Length::new(0.0))
            .px(),
        font_size,
        font_family: font.font_family.to_css_string(),
        font_weight: font.font_weight.value(),
        italic: font.font_style != FontStyle::NORMAL,
        underline: cv
            .clone_text_decoration_line()
            .contains(TextDecorationLine::UNDERLINE),
        line_height: match font.line_height {
            StyloLineHeight::Normal => LineHeight::Normal,
            StyloLineHeight::Number(n) => LineHeight::Number(n.0),
            StyloLineHeight::Length(l) => LineHeight::Px(l.0.px()),
        },
        text_align: match cv.clone_text_align() {
            StyloTextAlign::Center => TextAlign::Center,
            StyloTextAlign::End | StyloTextAlign::Right => TextAlign::End,
            _ => TextAlign::Start,
        },
        collapse_white_space: matches!(
            cv.clone_white_space_collapse(),
            Collapse::Collapse | Collapse::PreserveBreaks
        ),
        wrap: cv.clone_text_wrap_mode() == WrapMode::Wrap,
        clip,
        caret_color: match caret {
            GenericColorOrAuto::Auto => rgba(color),
            GenericColorOrAuto::Color(caret) => rgba(caret.resolve_to_absolute(&color)),
        },
        shadow: cv
            .get_effects()
            .box_shadow
            .0
            .iter()
            .find(|shadow| !shadow.inset)
            .map(|shadow| crate::computed::Shadow {
                x: shadow.base.horizontal.px(),
                y: shadow.base.vertical.px(),
                blur: shadow.base.blur.0.px(),
                spread: shadow.spread.px(),
                color: rgba(shadow.base.color.resolve_to_absolute(&color)),
            }),
    }
}

/// `stylo_taffy` converts computed values to `taffy::Style<Atom>`; a `TaffyTree` wants
/// `taffy::Style<String>`. The two differ only in the grid fields that carry line and area
/// names, which are left at their defaults; everything else is copied across.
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
