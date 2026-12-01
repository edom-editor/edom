;; web.sexp: see docs/design/package-model.md §1 and decision 0183.

(section
  (doc "# The web"
       ""
       "Web pages and their profiles."))

(operation page
  (doc "The page `buffer` shows or is fetching, if it is a page buffer.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "page")
        (signature "(&self, buffer: BufferId) -> Option<&Page>")))

(operation browse
  (doc "Open what `location` names (`parse_location`) and make its buffer current."
       "In a page buffer the page is replaced and the old one stays in the buffer's history;"
       "anywhere else a new buffer is made. Returns the buffer at once: the page arrives"
       "later, through `poll_background`.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "browse")
        (signature "(&mut self, location: &str) -> Result<BufferId, WireError>")))

(operation browse-in-profile
  (doc "Open `location` in a page of `profile`: in the current page if it is a web page of"
       "that profile, else in a new buffer. Pages the editor renders itself have no"
       "cookies, and open as [`Ed::browse`] opens them.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "browse_in_profile")
        (signature "(&mut self, location: &str, profile: &str) -> Result<BufferId, WireError>")))

(operation browse-in-new-buffer
  (doc "Open `location` in a new page buffer of the current workspace, in `profile`,"
       "without showing it: the page shown stays, as with a link opened in a background"
       "tab. Only `http:` and `https:` addresses (a link's `javascript:` or `file:` target is"
       "refused).")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "browse_in_new_buffer")
        (signature "(&mut self, location: &str, profile: &str) -> Result<BufferId, WireError>")))

(operation web-profile
  (doc "The profile of page buffer `buffer` ([`DEFAULT_PROFILE`] unless it was put in"
       "another).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "web_profile")
        (signature "(&self, buffer: BufferId) -> &str")))

(operation web-shows
  (doc "Whether a page of this host should show `url`: the host shows web pages and the"
       "URL is one a web view loads from the network.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "web_shows")
        (signature "(&self, url: &Url) -> bool")))

(operation web-open
  (doc "Make `buffer`, a new page buffer, a page of the host's and ask for `url`.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "web_open")
        (signature "(&mut self, buffer: BufferId, url: &Url) -> Result<(), WireError>")))

(operation web-capture-pdf-cancel
  (doc "Stop waiting for page `buffer`'s next PDF; what it waited for, if anything.")
  (effect external) (decide none) (answer sync) (wire none)
  (rust (forward "web_capture_pdf_cancel")
        (signature "(&mut self, buffer: BufferId) -> Option<String>")))

(operation web-capturing-pdf
  (doc "What page `buffer`'s next PDF is for, if something waits for it.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "web_capturing_pdf")
        (signature "(&self, buffer: BufferId) -> Option<&str>")))

(operation web-extension-page
  (doc "The extension whose own page `buffer` shows, if it shows one.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "web_extension_page")
        (signature "(&self, buffer: BufferId) -> Option<&str>")))

(operation is-pdf
  (doc "Whether `buffer` is a PDF buffer (spec/web/pdf.md).")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "is_pdf")
        (signature "(&self, buffer: BufferId) -> bool")))

(operation pdf-info
  (doc "Where PDF buffer `buffer` is and what it shows.")
  (effect pure) (decide none) (answer sync) (wire none)
  (rust (forward "pdf_info")
        (signature "(&self, buffer: BufferId) -> Option<PdfInfo>")))

(operation pdf-sync-forward
  (doc "SyncTeX's forward search (spec/web/pdf.md#R126): put PDF buffer `buffer`'s cursor"
       "on the place line `line` (1-based) of source file `file` made, found in the SyncTeX"
       "file beside the PDF on a thread; shown once its page has arrived, after a reload"
       "under way. Fails at once when there is no SyncTeX file; what the search finds, or"
       "does not, comes later (the echo area says why nothing moved).")
  (effect local) (decide none) (answer sync) (wire none)
  (rust (forward "pdf_sync_forward")
        (signature "(&mut self, buffer: BufferId, file: &Path, line: usize) -> Result<(), WireError>")))

(operation web-capture-pdf
  (doc "Ask for the next PDF web page `buffer` shows: it is downloaded instead of shown and"
       "handed to `then` once. `what` says what for. Replaces what waited for the page.")
  (effect external) (decide none) (answer async) (wire none)
  (rust (hand "ed/web.rs" "web_capture_pdf")
        (signature "(&mut self, buffer: BufferId, what: impl Into<String>, then: impl FnOnce(&mut Ed<'_>, PdfArrived) + Send + Sync + 'static)")))
