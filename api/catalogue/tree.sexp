;; tree.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# The tree on the wire"
       ""
       "The queries about nodes and the operations of a batch that change the tree"
       "(docs/reference/protocol.md §7 `query`, `ops`; decision 0010)."))

(operation position
  (doc "Point as a tree position: `(NODE OFFSET)`.")
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation position-at
  (doc "The tree position of offset `pos` of the buffer's text: `(NODE OFFSET)`.")
  (args (pos position))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation offset-of
  (doc "The offset in the buffer's text of a tree position, or `()` if it is not in the"
       "buffer's document.")
  (args (node node) (offset offset))
  (returns (or position nil))
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation focus
  (doc "The focused node of the buffer.")
  (returns node)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation document
  (doc "The buffer's `document` element.")
  (returns node)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation node
  (doc "Everything about one node, as a list of `(\"key\" VALUE)` pairs.")
  (args (node node))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation text
  (doc "The text projection of the subtree at `node`.")
  (args (node node))
  (returns string)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation element-by-id
  (doc "The first element at or below `root` whose `id` attribute is `id`, or `()`.")
  (args (root node) (id string))
  (returns (or node nil))
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 2))

(operation elements
  (doc "The elements below `root` (`None`: the buffer's document) that `matching` selects,"
       "in document order, at most `limit` of them, starting after node `after`.")
  (args (root (or node nil)) (matching element-match) (attrs (list-of string)) (limit size) (after (or node nil)))
  (returns value)
  (effect pure) (decide query) (answer sync) (wire query)
  (rust none "Rust asks every query with Ed::query")
  (since 3))

(operation set-position
  (doc "Move point of the batch's buffer to a tree position.")
  (args (node node-ref) (offset offset))
  (returns nil)
  (effect local) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 2))

(operation insert-node
  (doc "Build `content` under `parent` at `index`; an `index` of `()` (`None`) appends.")
  (args (parent node-ref) (index (or index nil)) (content node-content))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 2))

(operation remove-node
  (doc "Remove `node` and everything below it.")
  (args (node node-ref))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 2))

(operation move-node
  (doc "Move `node`, with everything below it, to `index` among `parent`'s children.")
  (args (node node-ref) (parent node-ref) (index (or index nil)))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 2))

(operation set-attr
  (doc "Set attribute `name` of element `node`; a `value` of `()` (`None`) removes it.")
  (args (node node-ref) (name string) (value (or string nil)))
  (returns nil)
  (effect reversible) (decide batch) (answer sync) (wire op)
  (rust none "Rust applies every operation of a batch with Ed::apply_ops")
  (since 2))
