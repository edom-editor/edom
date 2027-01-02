# Default keys

These are the keys a fresh edom binds before any init file runs: the core's own keymap
layers, as `describe-key` reports them. The tables were generated from a fresh editor
(`edom_packages::editor()`), so each row is what `C-h k` says for that key in that place.
Your init file can change any of them ([guide 2](../guide/02-configuring.md#keys)).

While edom runs, the help commands are the authority: `C-h k` describes a key where you are,
`C-h m` lists the layers its keys come from here, in the current state, and their keys, and `C-h w` names the keys of a
command.

**Where** says the context a key is looked up in:

| Where | Meaning |
|---|---|
| `global` | Evil off (`evil-mode` off, or `--emacs`), a text buffer. The `global` layer also applies in every evil state that does not bind the key. |
| `leader` | Evil's normal state in a text buffer, after `SPC`. |
| `normal`, `visual`, `insert` | That evil state in a text buffer. `normal` includes evil's motions. |
| `minibuffer` | A prompt is open (`M-x`), insert state. |
| `terminal`, `terminal-insert` | A terminal buffer, in normal state or in insert state. |
| `dired`, `magit`, `jj` | A buffer of that kind, in normal state (the layers `dired` and `dired/normal`, ...). |
| `dired-emacs` | A dired buffer with evil off (the layers `dired` and `dired/emacs`). |

The rows of a table headed `Key | Where | Command` have the format the guides' tables have,
which `core/tests/guide_keys.rs` checks against a fresh edom.

## Layers and precedence

A key is looked up in the layers that are on in the buffer, highest precedence first; the
first layer that binds it wins. Within one precedence, the layer a node nearer the cursor
brings wins (a link's keys over the page's); then the layers enabled in the buffer other
than its major mode's (`buffer:ID`); then the major mode's own, then its parent's, and so
on; then the newest. The layers, from the top:

| Layer | Precedence | On |
|---|---|---|
| `universal-argument` | 1000 | While a prefix argument is being typed (`C-u`) |
| `minibuffer`, `minibuffer-normal`, `minibuffer-emacs` | 400 | While a prompt is open |
| `transient` | 400 | Alone, while a transient menu has the keys |
| `web-hint` | 370 | While link hints are shown on a page (`f`) |
| `web`, `pdf`, `terminal` and their `/normal`, `/visual`, `/insert` layers | 360 | In a web page, a PDF, a terminal |
| `page`, `role:link` and a package mode's layers (`dired`, `magit`, `jj`, `help-mode`, `undo-tree`, ...) | 350 | In a page, on a link, in a buffer of that mode |
| `evil-leader`, `evil-leader-key` | 300 | Normal and visual states (`SPC`, or the key `evil-leader-key` names) |
| `input-method` | 270 | While an input method is on (`C-\`) |
| a minor mode's `L/normal`, `L/visual`, `L/insert`, `L/operator` | 260 | Where the mode is on, in that state |
| a major mode's `L/normal`, `L/visual`, `L/insert`, `L/operator` | 250 | In the mode's buffers and its descendants', in that state |
| evil-tex's layers | 220 | In TeX buffers |
| `evil-normal`, `evil-visual`, `evil-insert`, `evil-operator-pending` | 210 | In that evil state |
| `visual-line` and its state layers | 205 | Where `visual-line-mode` is on |
| `evil-motion` | 200 | Normal, visual and operator-pending states |
| `override-global-map` | 150 | Everywhere, once a use-package declaration binds in it |
| a minor mode's `L`, `L/emacs` | 120 | Where the mode is on |
| `buffer:ID`, a major mode's `L`, `L/emacs` | 100 | In that buffer, in the mode's buffers |
| `global` | 0 | Everywhere |

Minor modes' layers are decision 0124's. In the control Lisp the common
layers have short names (`global`, `normal`, `visual`, `insert`, `motion`, `leader`), and
Emacs's keymap names are aliases for them (`global-map`, `evil-normal-state-map`,
`dired-mode-map`, ...). The list is `lisp-api.md`'s [Keys](lisp-api.md#keys) section.

## Emacs's keys

With evil off, and in any evil state that does not bind the key. `s-` is the Command key.
The mark, the region and the editing keys are Emacs's (decisions 0140, 0141); a
query-replace reads its answers from `query-replace-map` (decision 0144). `C-c` and a letter
are the user's: edom binds none (decision 0146), and the leader map is under `C-c SPC`
(`evil-leader-alt-key`).

| Key | Where | Command | What |
|---|---|---|---|
| `RET` | `global` | `newline` | Insert a newline. |
| `DEL` | `global` | `delete-backward-char` | Delete the character before point. |
| `<delete>` | `global` | `delete-char` | Delete the character after point. |
| `<left>` | `global` | `backward-char` | Move point left one character. |
| `<right>` | `global` | `forward-char` | Move point right one character. |
| `<up>` | `global` | `previous-line` | Move point up one line, keeping its column. |
| `<down>` | `global` | `next-line` | Move point down one line, keeping its column. |
| `<home>` | `global` | `move-beginning-of-line` | Move point to the beginning of the line. |
| `<end>` | `global` | `move-end-of-line` | Move point to the end of the line. |
| `<prior>` | `global` | `scroll-down-command` | Scroll the view backward by a screenful, or by the prefix argument in lines. |
| `<next>` | `global` | `scroll-up-command` | Scroll the view forward by a screenful, or by the prefix argument in lines. |
| `s-+` | `global` | `global-text-scale-increase` | Make all text of the frame larger by a step: buffers, terminals, mode lines, the minibuffer and popups. |
| `s--` | `global` | `global-text-scale-decrease` | Make all text of the frame smaller by a step. |
| `s-0` | `global` | `global-text-scale-reset` | Draw the frame's text at the font's size again. |
| `s-=` | `global` | `global-text-scale-increase` | Make all text of the frame larger by a step: buffers, terminals, mode lines, the minibuffer and popups. |
| `s-Z` | `global` | `redo` | Redo the last undone change. |
| `s-a` | `global` | `select-whole-buffer` | Select the whole buffer, as linewise visual state from the first line to the last (Command-A); without evil, make it the region, as C-x h does. |
| `s-c` | `global` | `copy-selection` | Copy what is selected (the visual selection, of any kind) to the kill ring and the system clipboard, and leave visual state, as y does (Command-C). |
| `s-q` | `global` | `save-buffers-kill-terminal` | Quit the application. |
| `s-v` | `global` | `paste-clipboard` | Paste the clipboard (the newest kill): before point in normal state, as P does; over the selection in visual state, as p does; at the cursor in insert state, in the minibuffer and without evil (Command-V). |
| `s-x` | `global` | `cut-selection` | Cut what is selected to the kill ring and the system clipboard, as d does (Command-X). |
| `s-z` | `global` | `undo` | Undo the last change. |
| `M-$` | `global` | `jinx-correct` | Correct the misspelled word at point, or else the nearest one in the window: pick a correction, type one, or accept the word with @word (for good: edom's word list) or +word (for this session). |
| `M-,` | `global` | `xref-go-back` | Go back to where point was before the last jump to a definition, by the language server or by Agda; several jumps are gone back one at a time. |
| `M--` | `global` | `negative-argument` | Negate the prefix argument for the next command. |
| `M-.` | `global` | `lsp-find-definition` | Go to the definition of the symbol at point, as the buffer's language server finds it (xref-find-definitions). |
| `M-0` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-1` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-2` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-3` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-4` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-5` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-6` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-7` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-8` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-9` | `global` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `M-:` | `global` | `eval-expression` | Read a form in the minibuffer and evaluate it in the control Lisp, in the current buffer, and say its value. |
| `M-<` | `global` | `beginning-of-buffer` | Move point to the beginning of the buffer, leaving the mark where it was unless the region is active. |
| `M->` | `global` | `end-of-buffer` | Move point to the end of the buffer, leaving the mark where it was unless the region is active. |
| `M-?` | `global` | `lsp-find-references` | List the references to the symbol at point in a picker with preview (xref-find-references). |
| `M-g f` | `global` | `lsp-diagnostics` | List the language server's diagnostics of this buffer in a picker; moving through them shows each in the window (consult-flymake, flycheck-list-errors). |
| `M-g g` | `global` | `goto-line` | Go to the start of a line, counting from 1: the prefix argument, or a number read in the minibuffer. |
| `M-g i` | `global` | `imenu` | Read one of the definitions of the current buffer in the minibuffer and go to it, as consult-imenu does. |
| `M-g n` | `global` | `next-error` | Go to the next diagnostic of this buffer, wrapping round; in a buffer with none, to the next location of the list a build or search set last, and say what is there. |
| `M-g p` | `global` | `previous-error` | Go to the diagnostic before point in this buffer, wrapping round; in a buffer with none, to the location before in the list set last. |
| `M-g M-g` | `global` | `goto-line` | Go to the start of a line, counting from 1: the prefix argument, or a number read in the minibuffer. |
| `M-g M-n` | `global` | `next-error` | Go to the next diagnostic of this buffer, wrapping round; in a buffer with none, to the next location of the list a build or search set last, and say what is there. |
| `M-g M-p` | `global` | `previous-error` | Go to the diagnostic before point in this buffer, wrapping round; in a buffer with none, to the location before in the list set last. |
| `M-q` | `global` | `fill-paragraph` | Fill the paragraph at point at the fill column, keeping its fill prefix (indentation, a line comment's start, a list item's marker). |
| `M-s l` | `global` | `search-lines` | Read a line of the current buffer in the minibuffer, matching as the input changes, and go to it. |
| `M-s r` | `global` | `project-search` | Read a regular expression in the minibuffer and search the current buffer's project for it with ripgrep while it is typed. |
| `M-v` | `global` | `scroll-down-command` | Scroll the view backward by a screenful, or by the prefix argument in lines. |
| `M-x` | `global` | `execute-extended-command` | Read a command name in the minibuffer and run that command, with the prefix argument given to this one. |
| `M-y` | `global` | `yank-pop` | Right after a yank, replace the text it inserted with the next older entry of the kill ring, going round; a prefix argument N goes N entries on, a negative one back (Emacs's yank-pop). |
| `C-/` | `global` | `undo` | Undo the last change. |
| `C-?` | `global` | `redo` | Redo the last undone change. |
| `C-\` | `global` | `toggle-input-method` | Turn the input method of this buffer off, or turn the default one on (default-input-method; asking for it, as set-input-method does, when there is none). |
| `C-a` | `global` | `move-beginning-of-line` | Move point to the beginning of the line. |
| `C-b` | `global` | `backward-char` | Move point left one character. |
| `C-c M-g` | `global` | `magit-file-dispatch` | magit-file-dispatch: what magit does for the file the buffer visits (its blame menu among them), on C-c M-g as magit's global key. |
| `C-d` | `global` | `delete-char` | Delete the character after point. |
| `C-e` | `global` | `move-end-of-line` | Move point to the end of the line. |
| `C-f` | `global` | `forward-char` | Move point right one character. |
| `C-g` | `global` | `keyboard-quit` | Cancel the current key sequence and prefix argument, deactivate the mark, ask Lisp commands still running in the background and the last command's jobs to stop, and stop waiting for a page that is loading. |
| `C-h c` | `global` | `describe-key-briefly` | Read a key sequence and say in the echo area which command it runs, in one line. |
| `C-h e` | `global` | `view-echo-area-messages` | Show the *Messages* buffer: what the echo area said, oldest first, at its end. |
| `C-h f` | `global` | `describe-function` | Read the name of a function in the minibuffer, a command (native or Lisp) or a function of the control Lisp, and show in *Help* what it is, where it is defined, its keys or arguments, its advice and its documentation (Emacs's describe-function). |
| `C-h k` | `global` | `describe-key` | Read a key sequence and show in *Help* what it runs: the command, its effect class, where it is defined and its documentation. |
| `C-h m` | `global` | `describe-mode` | Show in *Help* what kind of buffer this is, which keymap layers its keys come from, highest precedence first, and the keys of each but the global one. |
| `C-h o` | `global` | `describe-symbol` | Read a name in the minibuffer and describe it in *Help*: as describe-function does a command or a function, else as describe-variable does a setting, a hook or a variable of the control Lisp (Emacs's describe-symbol). |
| `C-h v` | `global` | `describe-variable` | Read the name of a variable of the control Lisp (a define in an init file or one evaluated), of one of edom's settings (font, fill-column), of a package's setting or of a hook (after-save-hook), and show in *Help* its type, value, default, where it is defined and set and what it is for; for a hook, what runs on it. |
| `C-h w` | `global` | `where-is` | Read a command name in the minibuffer and report the keys bound to it. |
| `C-k` | `global` | `kill-line` | Kill the rest of the line, or the line break when point is at the end of a line. |
| `C-n` | `global` | `next-line` | Move point down one line, keeping its column. |
| `C-p` | `global` | `previous-line` | Move point up one line, keeping its column. |
| `C-r` | `global` | `search-backward` | Read a string in the minibuffer and move to its previous occurrence before point, wrapping around. |
| `C-s-f` | `global` | `toggle-frame-fullscreen` | Take the focused frame into the system's full screen, a Space of its own, or out of it, as the green button does. |
| `C-s` | `global` | `search-forward` | Read a string in the minibuffer and move to its next occurrence after point, wrapping around. |
| `C-u` | `global` | `universal-argument` | Begin a prefix argument for the next command: C-u alone means 4, each further C-u multiplies by 4, and digits or - typed after it give the number. |
| `C-v` | `global` | `scroll-up-command` | Scroll the view forward by a screenful, or by the prefix argument in lines. |
| `C-x +` | `global` | `balance-windows` | Give the windows equal sizes: the windows of every split share it equally. |
| `C-x 0` | `global` | `delete-window` | Remove the selected window; its space goes to a window beside it. |
| `C-x 1` | `global` | `delete-other-windows` | Make the selected window the only window of the workspace. |
| `C-x 2` | `global` | `split-window-below` | Split the selected window in two, one above the other, both showing the same buffer. |
| `C-x 3` | `global` | `split-window-right` | Split the selected window in two, side by side, both showing the same buffer. |
| `C-x 4 b` | `global` | `switch-to-buffer-other-window` | Read the name of a buffer of the current workspace in the minibuffer and show that buffer in another window, which is selected: the least recently selected other window, or a new one if the workspace has only one. |
| `C-x 4 f` | `global` | `find-file-other-window` | Read a file name in the minibuffer and visit the file in another window: the least recently selected other window, or a new one if the workspace has only one. |
| `C-x 4 p f` | `global` | `project-find-file-other-window` | Like project-find-file, opening the file in another window: the least recently selected other window, or a new one if the workspace has only one. |
| `C-x 4 C-f` | `global` | `find-file-other-window` | Read a file name in the minibuffer and visit the file in another window: the least recently selected other window, or a new one if the workspace has only one. |
| `C-x 5 0` | `global` | `delete-frame` | Close the focused frame. |
| `C-x 5 2` | `global` | `make-frame` | Open another frame (an OS window of this edom), a little right of and below this one: a new workspace, beside the current one in the row, whose window shows the current buffer too, with a point of its own; this frame keeps showing it. |
| `C-x 5 b` | `global` | `switch-to-buffer-other-frame` | Read the name of a buffer in the minibuffer and show it in another frame: a new one, as make-frame makes, which shows that buffer. |
| `C-x 5 f` | `global` | `find-file-other-frame` | Read a file name in the minibuffer and visit the file in another frame: a new one, as make-frame makes, which shows the file's buffer. |
| `C-x 5 o` | `global` | `other-frame` | Give the keyboard to the next frame, in the order frames were made, and bring it forward; with a prefix argument N, the Nth next (the Nth before for a negative one). |
| `C-x 5 C-f` | `global` | `find-file-other-frame` | Read a file name in the minibuffer and visit the file in another frame: a new one, as make-frame makes, which shows the file's buffer. |
| `C-x 8 RET` | `global` | `insert-char` | Read a character's Unicode name in the minibuffer, with completion, and insert the character at point; with a prefix argument N, N of them. |
| `C-x ^` | `global` | `enlarge-window` | Make the selected window a line higher; with a count, by that many. |
| `C-x b` | `global` | `switch-to-buffer` | Read the name of a buffer of the current workspace in the minibuffer and make that buffer current. |
| `C-x d` | `global` | `dired` | Read a directory name in the minibuffer, with completion, and show it in a dired buffer: its entries with their permissions and sizes, which keys there open, mark, delete, rename and copy. |
| `C-x f` | `global` | `set-fill-column` | Set the fill column of the current buffer to the prefix argument, or to the column of point without one. |
| `C-x g` | `global` | `browse-url` | Read a URL in the minibuffer and show the page: http:, https: or file:, a file name, or a host name (https is assumed). |
| `C-x k` | `global` | `kill-buffer` | Read the name of a buffer of the current workspace in the minibuffer (the current buffer by default) and remove that buffer. |
| `C-x o` | `global` | `other-window` | Select the next window in cyclic order (top left to bottom right); with a count, the window that many places on, or back for a negative count. |
| `C-x p f` | `global` | `project-find-file` | Read a file of the current buffer's project in the minibuffer and open it. |
| `C-x p g` | `global` | `project-search` | Read a regular expression in the minibuffer and search the current buffer's project for it with ripgrep while it is typed. |
| `C-x p p` | `global` | `project-switch` | Read a project in the minibuffer, one of those files were opened from or any directory, and go on to read one of its files as project-find-file does. |
| `C-x p w` | `global` | `project-workspace` | Read a project in the minibuffer and go to the workspace named after it, making the workspace if there is none; then read one of the project's files to open there. |
| `C-x r b` | `global` | `bookmark-jump` | Read a bookmark's name in the minibuffer and go to it (bookmark.el's bookmark-jump). |
| `C-x r l` | `global` | `bookmark-bmenu-list` | List the bookmarks in the buffer *Bookmarks* (bookmark.el's bookmark-bmenu-list), one flat list in the order they are kept, most recently set first unless reordered. |
| `C-x r m` | `global` | `bookmark-set` | Bookmark what this buffer shows (bookmark.el's bookmark-set): a page by its URL, kept whole, and its title; a file by its path and the line of point. |
| `C-x u` | `global` | `undo-tree-visualize` | Show the current buffer's undo tree in a window below: every step of its history with its branches, the current step drawn x. |
| `C-x {` | `global` | `shrink-window-horizontally` | Make the selected window a column narrower; with a count, by that many. |
| `C-x }` | `global` | `enlarge-window-horizontally` | Make the selected window a column wider; with a count, by that many. |
| `C-x RET C-\` | `global` | `set-input-method` | Read an input method's name with completion (TeX: latin-ltx.el's \to →; those packages define), turn it on in this buffer and make it the default that C-\ toggles (default-input-method). |
| `C-x <left>` | `global` | `previous-buffer` | Show the buffer this window showed before (Emacs's switch-to-prev-buffer), passing over buffers another window of the workspace shows while another will do (switch-to-prev-buffer-skip); with a count, that many times. |
| `C-x <right>` | `global` | `next-buffer` | Show the buffer previous-buffer left, else one this window has not shown (Emacs's switch-to-next-buffer), passing over buffers another window of the workspace shows while another will do; with a count, that many times. |
| `C-x C-+` | `global` | `text-scale-increase` | Make this buffer's text larger by a step (1.2 times), in every window that shows it. |
| `C-x C--` | `global` | `text-scale-decrease` | Make this buffer's text smaller by a step. |
| `C-x C-0` | `global` | `text-scale-reset` | Draw this buffer's text at the frame's size again. |
| `C-x C-=` | `global` | `text-scale-increase` | Make this buffer's text larger by a step (1.2 times), in every window that shows it. |
| `C-x C-c` | `global` | `save-buffers-kill-terminal` | Quit the application. |
| `C-x C-e` | `global` | `eval-last-sexp` | Evaluate the sexp that ends at point in the control Lisp (in evil's normal state, the one that ends with the cursor's character) and say its value. |
| `C-x C-f` | `global` | `find-file` | Read a file name in the minibuffer, with completion, and switch to a buffer visiting that file, reading it into the current workspace if no buffer visits it yet. |
| `C-x C-j` | `global` | `dired-jump` | Show the directory of the current buffer's file in dired, with point on the file. |
| `C-x C-r` | `global` | `recent-files` | Read one of the files opened lately in the minibuffer, most recent first, and open it. |
| `C-x C-s` | `global` | `save-buffer` | Save the buffer to its file if it has unsaved changes. |
| `C-x C-w` | `global` | `write-file` | Read a file name in the minibuffer, save the buffer there and make it visit that file. |
| `C-y` | `global` | `yank` | Insert the most recently killed text at point, leaving the mark at its start and point at its end. |
| `C-M-i` | `global` | `completion-at-point` | Complete the text before point now: ask completion-at-point-functions, which may ask a language server. |
| `C-SPC` | `global` | `set-mark-command` | Set the mark where point is and activate it, pushing the old mark onto the mark ring; typed again at once, deactivate it, leaving the mark set (C-SPC C-SPC). |
| `C-@` | `global` | `set-mark-command` | Set the mark where point is and activate it, pushing the old mark onto the mark ring; typed again at once, deactivate it, leaving the mark set (C-SPC C-SPC). |
| `C-x C-x` | `global` | `exchange-point-and-mark` | Put point where the mark is and the mark where point was, and activate the mark. |
| `C-x h` | `global` | `mark-whole-buffer` | Put point at the beginning of the buffer and the mark at its end, and activate it: the whole buffer is the region. |
| `M-@` | `global` | `mark-word` | Set the mark at the end of the next word (with a prefix argument N, N words; negative, before point) and activate it, leaving point where it is. |
| `C-w` | `global` | `kill-region` | Kill the text between point and the mark (the region), whether or not the region is active. |
| `M-w` | `global` | `kill-ring-save` | Copy the text between point and the mark (the region) to the kill ring, and so to the system clipboard, and deactivate the mark. |
| `M-f` | `global` | `forward-word` | Move point forward over a word (with a prefix argument N, N words; back for a negative N): past what is not a word, then to the word's end. |
| `M-b` | `global` | `backward-word` | Move point back to the start of a word (with a prefix argument N, N words). |
| `M-d` | `global` | `kill-word` | Kill to the end of the word after point (with a prefix argument N, N words; back for a negative N). |
| `M-DEL` | `global` | `backward-kill-word` | Kill back to the start of the word before point (with a prefix argument N, N words). |
| `C-DEL` | `global` | `backward-kill-word` | Kill back to the start of the word before point (with a prefix argument N, N words). |
| `M-u` | `global` | `upcase-word` | Make the word after point upper case and move over it (with a prefix argument N, N words; the words before point for a negative N, which leaves point). |
| `M-l` | `global` | `downcase-word` | Make the word after point lower case and move over it (with a prefix argument N, N words; the words before point for a negative N, which leaves point). |
| `M-c` | `global` | `capitalize-word` | Capitalize the word after point (its first letter upper case, the rest lower) and move over it (with a prefix argument N, N words). |
| `C-x C-u` | `global` | `upcase-region` | Make the text between point and the mark upper case. |
| `C-x C-l` | `global` | `downcase-region` | Make the text between point and the mark lower case. |
| `C-t` | `global` | `transpose-chars` | Swap the characters before and after point and move forward one; at the end of a line, swap the two characters before point. |
| `M-t` | `global` | `transpose-words` | Swap the word before (or around) point with the word after it and leave point after them; what is between them stays (FOO, BAR becomes BAR, FOO). |
| `M-z` | `global` | `zap-to-char` | Read a character and kill up to and including its next occurrence (with a prefix argument N, the Nth; before point for a negative N). |
| `M-SPC` | `global` | `just-one-space` | Delete the spaces and tabs around point, leaving one space (with a prefix argument N, N spaces). |
| `M-\` | `global` | `delete-horizontal-space` | Delete the spaces and tabs around point; with a prefix argument, only those before point. |
| `M-m` | `global` | `back-to-indentation` | Move point to the first character on the line that is not a space or a tab. |
| `M-}` | `global` | `forward-paragraph` | Move point to the end of the paragraph: the blank line after it, or the end of the buffer (with a prefix argument N, N paragraphs; back for a negative N). |
| `M-{` | `global` | `backward-paragraph` | Move point to the start of the paragraph: the blank line before it, or the start of the buffer (with a prefix argument N, N paragraphs). |
| `C-M-f` | `global` | `forward-sexp` | Move point over the next balanced expression: a bracketed group, a string or a symbol (with a prefix argument N, N of them; back for a negative N). |
| `C-M-b` | `global` | `backward-sexp` | Move point back over the balanced expression before it (with a prefix argument N, N of them). |
| `C-o` | `global` | `open-line` | Insert a newline after point, leaving point before it (with a prefix argument N, N newlines). |
| `M-;` | `global` | `comment-dwim` | With an active region, comment its lines out, or in again when every one is commented; otherwise go to the comment on the current line, adding one at its end if it has none. |
| `M-%` | `global` | `query-replace` | Replace some occurrences of a string, asking about each: read the string and its replacement, then show each match from point on (or in the active region) and read y or SPC (replace), n or DEL (skip), ! (replace the rest), . (replace and stop), q or RET (stop). |
| `C-M-%` | `global` | `query-replace-regexp` | Replace some matches of a regular expression, asking about each, as query-replace does. |
| `C-x (` | `global` | `kmacro-start-macro` | Record a keyboard macro until C-x ) or F4; with C-u, play the last macro and append to it; with a number, start the counter there. |
| `C-x C-k s` | `global` | `kmacro-start-macro` | As C-x (. |
| `<f3>` | `global` | `kmacro-start-macro-or-insert-counter` | Record a keyboard macro; while one is recorded or played, insert the macro counter and add 1 to it. |
| `<f11>` | `global` | `toggle-frame-fullscreen` | Take the focused frame into the system's full screen, a Space of its own, or out of it, as the green button does. |
| `C-x )` | `global` | `kmacro-end-macro` | End the keyboard macro being recorded; with a count N, play it N - 1 times more (0: until it stops). |
| `<f4>` | `global` | `kmacro-end-or-call-macro` | End the keyboard macro being recorded, or play the last one a count times. |
| `C-x e` | `global` | `kmacro-end-and-call-macro` | End the macro being recorded, then play the last one a count times; e right after plays it again. |
| `C-x C-k C-k` | `global` | `kmacro-end-or-call-macro-repeat` | End the macro being recorded or play the last one; C-k right after plays it again. |
| `C-x C-k C-l` | `global` | `kmacro-call-ring-2nd-repeat` | Play the macro before the last one; C-l right after plays it again. |
| `C-x C-k C-n` | `global` | `kmacro-cycle-ring-next` | Make the next macro of the ring the last one; C-n right after goes on. |
| `C-x C-k C-p` | `global` | `kmacro-cycle-ring-previous` | Make the previous macro of the ring the last one; C-p right after goes on. |
| `C-x C-k C-d` | `global` | `kmacro-delete-ring-head` | Forget the last keyboard macro; the next of the ring becomes the last. |
| `C-x C-k C-t` | `global` | `kmacro-swap-ring` | Swap the last keyboard macro and the one before it. |
| `C-x C-k C-v` | `global` | `kmacro-view-macro-repeat` | Show the last keyboard macro; C-v right after shows the ones before it. |
| `C-x C-k C-i` | `global` | `kmacro-insert-counter` | Insert the macro counter and add the count (1) to it; with C-u insert its previous value. |
| `C-x C-k TAB` | `global` | `kmacro-insert-counter` | As C-x C-k C-i. |
| `C-x C-k C-c` | `global` | `kmacro-set-counter` | Set the macro counter to the count, or to a number read. |
| `C-x C-k C-a` | `global` | `kmacro-add-counter` | Add the count, or a number read, to the macro counter. |
| `C-x C-k C-f` | `global` | `kmacro-set-format` | Read the macro counter's format (%d, %03d, %x, ...). |
| `C-x C-k n` | `global` | `kmacro-name-last-macro` | Make the last keyboard macro a command of the name read. |
| `C-x C-k b` | `global` | `kmacro-bind-to-key` | Bind the last keyboard macro to a key read (0 to 9 or A to Z alone: C-x C-k and that key). |
| `C-x C-k e` | `global` | `edit-kbd-macro` | Edit a keyboard macro (the last, @a, or one by name) in a buffer, one key a line; C-c C-c stores it. |
| `C-x C-k RET` | `global` | `kmacro-edit-macro` | Edit the last keyboard macro in a buffer. |
| `C-x C-k C-e` | `global` | `kmacro-edit-macro` | As C-x C-k RET. |
| `C-x C-k r` | `global` | `apply-macro-to-region-lines` | Play the last keyboard macro at the start of each line of the region, as one undo step. |

## The leader

In normal state, `SPC` followed by these, and `C-c SPC` followed by them anywhere, evil or
not. The keys are settings: `evil-leader-key` (`SPC`), `evil-leader-alt-key` (`C-c SPC`),
and for a mode's own localleader map `evil-localleader-key` (`SPC m`) and
`evil-localleader-alt-key` (`C-c SPC m`); no mode has a localleader map until an init file
binds one (decision 0142). Press `SPC` and wait for the which-key panel to see what can
follow. `SPC w |` sets the window's width, as `C-w |` does.

| Key | Where | Command | What |
|---|---|---|---|
| `SPC ,` | `leader` | `switch-to-buffer` | Read the name of a buffer of the current workspace in the minibuffer and make that buffer current. |
| `SPC .` | `leader` | `find-file` | Read a file name in the minibuffer, with completion, and switch to a buffer visiting that file, reading it into the current workspace if no buffer visits it yet. |
| `SPC :` | `leader` | `execute-extended-command` | Read a command name in the minibuffer and run that command, with the prefix argument given to this one. |
| `SPC b M` | `leader` | `bookmark-delete` | Read a bookmark's name in the minibuffer and forget the bookmark. |
| `SPC b [` | `leader` | `previous-buffer` | Show the buffer this window showed before (Emacs's switch-to-prev-buffer), passing over buffers another window of the workspace shows while another will do (switch-to-prev-buffer-skip); with a count, that many times. |
| `SPC b ]` | `leader` | `next-buffer` | Show the buffer previous-buffer left, else one this window has not shown (Emacs's switch-to-next-buffer), passing over buffers another window of the workspace shows while another will do; with a count, that many times. |
| `SPC b b` | `leader` | `switch-to-buffer` | Read the name of a buffer of the current workspace in the minibuffer and make that buffer current. |
| `SPC b d` | `leader` | `kill-current-buffer` | Remove the current buffer and switch to the workspace's most recently used other one, or to a new *scratch* if it was the workspace's last. |
| `SPC b k` | `leader` | `kill-current-buffer` | Remove the current buffer and switch to the workspace's most recently used other one, or to a new *scratch* if it was the workspace's last. |
| `SPC b l` | `leader` | `evil-switch-to-windows-last-buffer` | Switch to the buffer the selected window showed before this one, or else to the buffer that was current before this one in the current workspace. |
| `SPC b m` | `leader` | `bookmark-set` | Bookmark what this buffer shows (bookmark.el's bookmark-set): a page by its URL, kept whole, and its title; a file by its path and the line of point. |
| `SPC b r` | `leader` | `revert-buffer` | Replace the buffer's text with its file's, without asking. |
| `SPC f S` | `leader` | `write-file` | Read a file name in the minibuffer, save the buffer there and make it visit that file. |
| `SPC f Y` | `leader` | `copy-file-to-clipboard` | Put the buffer's file on the system clipboard as a file, as the Finder's Copy does: paste it in the Finder, a mail or a chat. In a PDF or image buffer, the file shown; in dired, the marked files or the one at point. |
| `SPC f r` | `leader` | `recent-files` | Read one of the files opened lately in the minibuffer, most recent first, and open it. |
| `SPC f s` | `leader` | `save-buffer` | Save the buffer to its file if it has unsaved changes. |
| `SPC f y` | `leader` | `copy-buffer-file-path` | Put the absolute path of the buffer's file on the kill ring, or the buffer's directory if it visits no file. |
| `SPC g g` | `leader` | `magit-status` | Show the git status of the repository the buffer is in, as magit does: the branch, untracked files, unstaged and staged changes with their hunks folded, and the commits not pushed (or the recent ones). |
| `SPC h e` | `leader` | `view-echo-area-messages` | Show the *Messages* buffer: what the echo area said, oldest first, at its end. |
| `SPC h f` | `leader` | `describe-function` | Read the name of a function in the minibuffer, a command (native or Lisp) or a function of the control Lisp, and show in *Help* what it is, where it is defined, its keys or arguments, its advice and its documentation (Emacs's describe-function). |
| `SPC h k` | `leader` | `describe-key` | Read a key sequence and show in *Help* what it runs: the command, its effect class, where it is defined and its documentation. |
| `SPC h m` | `leader` | `describe-mode` | Show in *Help* what kind of buffer this is, which keymap layers its keys come from, highest precedence first, and the keys of each but the global one. |
| `SPC h o` | `leader` | `describe-symbol` | Read a name in the minibuffer and describe it in *Help*: as describe-function does a command or a function, else as describe-variable does a setting, a hook or a variable of the control Lisp (Emacs's describe-symbol). |
| `SPC h t` | `leader` | `load-theme` | Choose the theme by name, or "auto" to follow the system's appearance with the light and dark theme used last ("light" and "dark" are those two). |
| `SPC h v` | `leader` | `describe-variable` | Read the name of a variable of the control Lisp (a define in an init file or one evaluated), of one of edom's settings (font, fill-column), of a package's setting or of a hook (after-save-hook), and show in *Help* its type, value, default, where it is defined and set and what it is for; for a hook, what runs on it. |
| `SPC h w` | `leader` | `where-is` | Read a command name in the minibuffer and report the keys bound to it. |
| `SPC p f` | `leader` | `project-find-file` | Read a file of the current buffer's project in the minibuffer and open it. |
| `SPC p p` | `leader` | `project-switch` | Read a project in the minibuffer, one of those files were opened from or any directory, and go on to read one of its files as project-find-file does. |
| `SPC q q` | `leader` | `save-buffers-kill-terminal` | Quit the application. |
| `SPC s d` | `leader` | `search-directory` | Like project-search, in the directory of the current buffer's file and below. |
| `SPC s i` | `leader` | `imenu` | Read one of the definitions of the current buffer in the minibuffer and go to it, as consult-imenu does. |
| `SPC s p` | `leader` | `project-search` | Read a regular expression in the minibuffer and search the current buffer's project for it with ripgrep while it is typed. |
| `SPC s s` | `leader` | `search-lines` | Read a line of the current buffer in the minibuffer, matching as the input changes, and go to it. |
| `SPC u` | `leader` | `universal-argument` | Begin a prefix argument for the next command: C-u alone means 4, each further C-u multiplies by 4, and digits or - typed after it give the number. |
| `SPC w +` | `leader` | `evil-window-increase-height` | Make the selected window a line higher; with a count, by that many. |
| `SPC w -` | `leader` | `evil-window-decrease-height` | Make the selected window a line lower; with a count, by that many. |
| `SPC w <` | `leader` | `evil-window-decrease-width` | Make the selected window a column narrower; with a count, by that many. |
| `SPC w =` | `leader` | `balance-windows` | Give the windows equal sizes: the windows of every split share it equally. |
| `SPC w >` | `leader` | `evil-window-increase-width` | Make the selected window a column wider; with a count, by that many. |
| `SPC w H` | `leader` | `evil-window-move-far-left` | Move the selected window to the far left, at full height. |
| `SPC w J` | `leader` | `evil-window-move-very-bottom` | Move the selected window to the very bottom, at full width. |
| `SPC w K` | `leader` | `evil-window-move-very-top` | Move the selected window to the very top, at full width. |
| `SPC w L` | `leader` | `evil-window-move-far-right` | Move the selected window to the far right, at full height. |
| `SPC w R` | `leader` | `evil-window-rotate-upwards` | Rotate the windows: every window moves to the previous place in cyclic order and the first to the last. |
| `SPC w S` | `leader` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `SPC w U` | `leader` | `winner-redo` | Go forward again to the window configuration winner-undo left. |
| `SPC w W` | `leader` | `evil-window-prev` | Select the previous window in cyclic order, wrapping. |
| `SPC w _` | `leader` | `evil-window-set-height` | Make the selected window as high as the count says, in lines; without a count, as high as it can be. |
| `SPC w b` | `leader` | `evil-window-bottom-right` | Select the bottom right window. |
| `SPC w c` | `leader` | `evil-window-delete` | Remove the selected window and give the windows beside it equal sizes. |
| `SPC w h` | `leader` | `evil-window-left` | Select the window to the left of the selected one; with a count, that many windows away. |
| `SPC w j` | `leader` | `evil-window-down` | Select the window below the selected one; with a count, that many windows away. |
| `SPC w k` | `leader` | `evil-window-up` | Select the window above the selected one; with a count, that many windows away. |
| `SPC w l` | `leader` | `evil-window-right` | Select the window to the right of the selected one; with a count, that many windows away. |
| `SPC w n` | `leader` | `evil-window-new` | Split the selected window and show a new empty buffer, *new*, in the new window below, which is selected. |
| `SPC w o` | `leader` | `delete-other-windows` | Make the selected window the only window of the workspace. |
| `SPC w p` | `leader` | `evil-window-mru` | Select the window that was selected before this one. |
| `SPC w q` | `leader` | `evil-quit` | Remove the selected window (:q). |
| `SPC w r` | `leader` | `evil-window-rotate-downwards` | Rotate the windows: every window moves to the next place in cyclic order and the last to the first. |
| `SPC w s` | `leader` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `SPC w t` | `leader` | `evil-window-top-left` | Select the top left window. |
| `SPC w u` | `leader` | `winner-undo` | Go back to the window configuration (splits, sizes, buffers shown) from before the last command that changed it. |
| `SPC w v` | `leader` | `evil-window-vsplit` | Split the selected window: a new window to its right shows the same buffer and is selected. |
| `SPC w w` | `leader` | `evil-window-next` | Select the next window in cyclic order (top left to bottom right), wrapping. |
| `SPC w C-H` | `leader` | `evil-window-move-far-left` | Move the selected window to the far left, at full height. |
| `SPC w C-J` | `leader` | `evil-window-move-very-bottom` | Move the selected window to the very bottom, at full width. |
| `SPC w C-K` | `leader` | `evil-window-move-very-top` | Move the selected window to the very top, at full width. |
| `SPC w C-L` | `leader` | `evil-window-move-far-right` | Move the selected window to the far right, at full height. |
| `SPC w C-R` | `leader` | `evil-window-rotate-upwards` | Rotate the windows: every window moves to the previous place in cyclic order and the first to the last. |
| `SPC w C-S` | `leader` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `SPC w C-W` | `leader` | `evil-window-prev` | Select the previous window in cyclic order, wrapping. |
| `SPC w C-_` | `leader` | `evil-window-set-height` | Make the selected window as high as the count says, in lines; without a count, as high as it can be. |
| `SPC w C-b` | `leader` | `evil-window-bottom-right` | Select the bottom right window. |
| `SPC w C-c` | `leader` | `evil-window-delete` | Remove the selected window and give the windows beside it equal sizes. |
| `SPC w C-n` | `leader` | `evil-window-new` | Split the selected window and show a new empty buffer, *new*, in the new window below, which is selected. |
| `SPC w C-o` | `leader` | `delete-other-windows` | Make the selected window the only window of the workspace. |
| `SPC w C-p` | `leader` | `evil-window-mru` | Select the window that was selected before this one. |
| `SPC w C-r` | `leader` | `evil-window-rotate-downwards` | Rotate the windows: every window moves to the next place in cyclic order and the last to the first. |
| `SPC w C-s` | `leader` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `SPC w C-t` | `leader` | `evil-window-top-left` | Select the top left window. |
| `SPC w C-v` | `leader` | `evil-window-vsplit` | Split the selected window: a new window to its right shows the same buffer and is selected. |
| `SPC w C-w` | `leader` | `evil-window-next` | Select the next window in cyclic order (top left to bottom right), wrapping. |
| `SPC x` | `leader` | `scratch-buffer` | Switch to the current workspace's *scratch* buffer, creating it if there is none. |
| `SPC RET` | `leader` | `bookmark-jump` | Read a bookmark's name in the minibuffer and go to it (bookmark.el's bookmark-jump). |
| `SPC TAB 1` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 2` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 3` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 4` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 5` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 6` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 7` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 8` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB 9` | `leader` | `workspace-select` | Go to a workspace by its number in the row, counting from 1. |
| `SPC TAB [` | `leader` | `workspace-previous` | Go to the previous workspace in the row, wrapping at the start. |
| `SPC TAB ]` | `leader` | `workspace-next` | Go to the next workspace in the row, wrapping at the end. |
| `SPC TAB d` | `leader` | `workspace-close` | Remove the current workspace and its buffers and go to the most recently used other workspace. |
| `SPC TAB n` | `leader` | `workspace-new` | Create a workspace with an empty *scratch* to the right of the current one in the row, and go there. |
| `SPC TAB r` | `leader` | `workspace-rename` | Read a name in the minibuffer and give it to the current workspace. |
| `SPC TAB TAB` | `leader` | `workspace-switch` | Read a workspace name in the minibuffer and go to that workspace. |
| `SPC SPC` | `leader` | `project-find-file` | Read a file of the current buffer's project in the minibuffer and open it. |

## Normal state

Evil's normal state, with its motions (which also apply in visual state and after an
operator). `` ` `` goes to a mark; `C-w |` sets the window's width.

| Key | Where | Command | What |
|---|---|---|---|
| `"` | `normal` | `evil-use-register` | Read a register's name for the next command: `"ayy` copies into a, `"Ayy` appends, `"ap` puts it, `"_dd` deletes into nothing, `"+yiw` copies to the pasteboard; `:reg` lists them (docs/spec/input/evil.md R110). |
| `.` | `normal` | `evil-repeat` | Repeat the last change by typing its keys again. |
| `:` | `normal` | `evil-ex` | Read an ex command line (`:`) in the minibuffer and run it: a range, a command and its argument. |
| `<` | `normal` | `evil-shift-left` | Shift the selected lines left by the shift width, as far as they have blanks; with a count that many times; in a block, from the block's left edge. |
| `=` | `normal` | `evil-indent` | Indent the lines the next motion or text object touches, or those of the selection, by the buffer's mode (indent-region). |
| `@` | `normal` | `evil-execute-macro` | Read a register's name and type its text as keys (a macro `q` recorded, or any text: `@0`, `@+`), with a count that many times; `@:` runs the last ex line again; `@@` plays the last register again (docs/spec/input/kmacro.md). |
| `>` | `normal` | `evil-shift-right` | Shift the selected lines right by the shift width (:set sw), with a count that many times; in a block, at the block's left edge. |
| `A` | `normal` | `evil-append-line` | Enter insert state at the end of the line. |
| `C` | `normal` | `evil-change-line` | Delete to the end of the line and enter insert state. |
| `D` | `normal` | `evil-delete-line` | Delete to the end of the line. |
| `I` | `normal` | `evil-insert-line` | Enter insert state at the first non-blank character of the line. |
| `J` | `normal` | `evil-join` | Join the line with the next one. |
| `K` | `normal` | `lsp-hover` | Show what the language server says about the symbol at point in the echo area. |
| `O` | `normal` | `evil-open-above` | Open a line above the current one and enter insert state on it. |
| `P` | `normal` | `evil-paste-before` | Insert the register (`"x` names one, else the unnamed one) before point, or above the line if it holds lines. |
| `R` | `normal` | `evil-replace-state` | Enter replace state: insert state in which each character typed replaces the one at point (a line's end is extended), and DEL puts back what was typed over. |
| `S` | `normal` | `evil-change-whole-line` | Empty the line and enter insert state. |
| `V` | `normal` | `evil-visual-line` | Select lines: enter linewise visual state, or leave it. |
| `X` | `normal` | `evil-delete-backward-char` | Delete the character before point. |
| `Y` | `normal` | `evil-yank-line` | Copy the line into the register. |
| `[ s` | `normal` | `jinx-previous` | Go to the start of the previous misspelled word (with a count, the count'th), round to the last at the start of the buffer. |
| `] s` | `normal` | `jinx-next` | Go to the start of the next misspelled word (with a count, the count'th), round to the first at the end of the buffer. |
| `a` | `normal` | `evil-append` | Enter insert state after the character at point. |
| `c` | `normal` | `evil-change` | Delete the text the next motion or text object covers, or the selection, and enter insert state. |
| `d` | `normal` | `evil-delete` | Delete the text the next motion or text object covers, or the selection, and store it in the register. |
| `g L` | `normal` | `evil-lion-right` | Read a character and align the lines the next motion or text object touches, or the lines of the selection, on it: blanks are added after each of its occurrences so that what follows the character lines up. |
| `g U` | `normal` | `evil-upcase` | Make the selection upper case, or the text the next motion or text object covers (gU). |
| `g c` | `normal` | `evil-commentary` | Comment or uncomment the lines the next motion or text object touches, or the lines of the selection (gcc for the current line). |
| `g d` | `normal` | `lsp-find-definition` | Go to the definition of the symbol at point, as the buffer's language server finds it (xref-find-definitions). |
| `g l` | `normal` | `evil-lion-left` | Read a character and align the lines the next motion or text object touches, or the lines of the selection, on it: blanks are added before each of its occurrences so that the character itself lines up. |
| `g q` | `normal` | `evil-fill-and-move` | Fill the lines the next motion or text object touches, or those of the selection, at the fill column, keeping their fill prefix, and move to the last line filled. |
| `g u` | `normal` | `evil-downcase` | Make the selection lower case, or the text the next motion or text object covers (gu). |
| `g w` | `normal` | `evil-fill` | Fill the lines the next motion or text object touches, or those of the selection, at the fill column, keeping their fill prefix; point stays on its text. |
| `g y` | `normal` | `evil-commentary-yank` | Copy what the next motion or text object covers, or the selection, into the register, then comment or uncomment its lines (gyy for the current line). |
| `g ~` | `normal` | `evil-invert-case` | Switch the case of the selection, or of the text the next motion or text object covers (g~). |
| `i` | `normal` | `evil-insert` | Enter insert state at point. |
| `m` | `normal` | `evil-set-marker` | Read a mark's name and set the mark at point: a to z for the buffer, A to Z global (the buffer too; kept in the session). |
| `o` | `normal` | `evil-open-below` | Open a line below the current one and enter insert state on it. |
| `p` | `normal` | `evil-paste-after` | Insert the register (`"x` names one, else the unnamed one) after point, or below the line if it holds lines. |
| `q` | `normal` | `evil-record-macro` | Read a register's name (a to z, 0 to 9, `"`; upper case appends) and record the keys typed next into it as a keyboard macro, until `q` again, stored as text in Vim's notation (`dw<Esc>`) that `"ap` puts and `"ay$` yanks back; the mode line says `Def @a`. |
| `r` | `normal` | `evil-replace` | Read a character and replace the character at point with it. |
| `s` | `normal` | `evil-substitute` | Delete the character at point and enter insert state. |
| `u` | `normal` | `evil-undo` | Undo the last change. |
| `v` | `normal` | `evil-visual-char` | Select characters: enter characterwise visual state, or leave it. |
| `x` | `normal` | `evil-delete-char` | Delete the character at point. |
| `y` | `normal` | `evil-yank` | Copy the text the next motion or text object covers, or the selection, into the register. |
| `z =` | `normal` | `jinx-correct` | Correct the misspelled word at point, or else the nearest one in the window: pick a correction, type one, or accept the word with @word (for good: edom's word list) or +word (for this session). |
| `~` | `normal` | `evil-invert-char` | Switch the case of the character at point and move right. |
| `<delete>` | `normal` | `evil-delete-char` | Delete the character at point. |
| `s-/` | `normal` | `evil-commentary-line` | Comment or uncomment the current line, count lines, or the lines of the selection. |
| `C-r` | `normal` | `evil-redo` | Redo the last undone change. |
| `C-v` | `normal` | `evil-visual-block` | Select a rectangle: enter visual block state, or leave it. |
| `$` | `normal` | `evil-end-of-line` | Move to the end of the line. |
| `%` | `normal` | `evil-jump-item` | Move to the bracket matching the next bracket on the line. |
| `'` | `normal` | `evil-goto-mark-line` | Read a mark's name and go to the first non-blank of its line; linewise with an operator. |
| `,` | `normal` | `evil-repeat-find-char-reverse` | Repeat the last f, F, t or T in the other direction. |
| `/` | `normal` | `search-forward` | Read a string in the minibuffer and move to its next occurrence after point, wrapping around. |
| `0` | `normal` | `evil-beginning-of-line` | Move to the start of the line. |
| `1` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `2` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `3` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `4` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `5` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `6` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `7` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `8` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `9` | `normal` | `digit-argument` | Add the typed digit to the prefix argument for the next command. |
| `;` | `normal` | `evil-repeat-find-char` | Repeat the last f, F, t or T. |
| `?` | `normal` | `search-backward` | Read a string in the minibuffer and move to its previous occurrence before point, wrapping around. |
| `B` | `normal` | `evil-backward-WORD-begin` | Move to the start of the previous blank-delimited word. |
| `E` | `normal` | `evil-forward-WORD-end` | Move to the end of the blank-delimited word. |
| `F` | `normal` | `evil-find-char-backward` | Read a character and move to its previous occurrence on the line. |
| `G` | `normal` | `evil-goto-line` | Move to the last line, or to the line given by the count. |
| `N` | `normal` | `search-previous` | Repeat the last search in the opposite direction. |
| `T` | `normal` | `evil-find-char-to-backward` | Read a character and move to just after its previous occurrence on the line. |
| `W` | `normal` | `evil-forward-WORD-begin` | Move to the start of the next blank-delimited word. |
| `^` | `normal` | `evil-first-non-blank` | Move to the first non-blank character of the line. |
| `b` | `normal` | `evil-backward-word-begin` | Move to the start of the previous word. |
| `e` | `normal` | `evil-forward-word-end` | Move to the end of the word. |
| `f` | `normal` | `evil-find-char` | Read a character and move to its next occurrence on the line. |
| `g $` | `normal` | `evil-end-of-visual-line` | Move to the end of the screen line, or of the screen line count - 1 down. |
| `g 0` | `normal` | `evil-beginning-of-visual-line` | Move to the start of the screen line. |
| `g g` | `normal` | `evil-goto-first-line` | Move to the first line, or to the line given by the count. |
| `g j` | `normal` | `evil-next-visual-line` | Move down a screen line, keeping the screen column. |
| `g k` | `normal` | `evil-previous-visual-line` | Move up a screen line, keeping the screen column. |
| `g <home>` | `normal` | `evil-beginning-of-visual-line` | Move to the start of the screen line. |
| `g <end>` | `normal` | `evil-end-of-visual-line` | Move to the end of the screen line, or of the screen line count - 1 down. |
| `h` | `normal` | `evil-backward-char` | Move left on the line. |
| `j` | `normal` | `evil-next-line` | Move down a line, keeping the column. |
| `k` | `normal` | `evil-previous-line` | Move up a line, keeping the column. |
| `l` | `normal` | `evil-forward-char` | Move right on the line. |
| `n` | `normal` | `search-next` | Repeat the last search in its direction. |
| `t` | `normal` | `evil-find-char-to` | Read a character and move to just before its next occurrence on the line. |
| `w` | `normal` | `evil-forward-word-begin` | Move to the start of the next word. |
| `{` | `normal` | `evil-backward-paragraph` | Move to the previous empty line. |
| `}` | `normal` | `evil-forward-paragraph` | Move to the next empty line. |
| `RET` | `normal` | `evil-ret` | Move down to the first non-blank character of the next line. |
| `ESC` | `normal` | `evil-normal-state` | Return to normal state and cancel a pending operator, count or key sequence. |
| `DEL` | `normal` | `evil-backward-char` | Move left on the line. |
| `<left>` | `normal` | `evil-backward-char` | Move left on the line. |
| `<right>` | `normal` | `evil-forward-char` | Move right on the line. |
| `<up>` | `normal` | `evil-previous-line` | Move up a line, keeping the column. |
| `<down>` | `normal` | `evil-next-line` | Move down a line, keeping the column. |
| `<home>` | `normal` | `evil-beginning-of-line` | Move to the start of the line. |
| `<end>` | `normal` | `evil-end-of-line` | Move to the end of the line. |
| `<prior>` | `normal` | `evil-scroll-line-up` | Scroll the view up a line, keeping point at the same place on screen. |
| `<next>` | `normal` | `evil-scroll-line-down` | Scroll the view down a line, keeping point at the same place on screen. |
| `C-d` | `normal` | `evil-scroll-down` | Move down half a page, or by the count in lines, and scroll the view with point. |
| `C-i` | `normal` | `evil-jump-forward` | Go forward again in the jump list after C-o, with a count that many places. |
| `C-o` | `normal` | `evil-jump-backward` | Go back to an older place in the jump list (G, gg, %, {, }, searches, marks and :line add to it), with a count that many. |
| `C-u` | `normal` | `evil-scroll-up` | Move up half a page, or by the count in lines, and scroll the view with point. |
| `C-w +` | `normal` | `evil-window-increase-height` | Make the selected window a line higher; with a count, by that many. |
| `C-w -` | `normal` | `evil-window-decrease-height` | Make the selected window a line lower; with a count, by that many. |
| `C-w <` | `normal` | `evil-window-decrease-width` | Make the selected window a column narrower; with a count, by that many. |
| `C-w =` | `normal` | `balance-windows` | Give the windows equal sizes: the windows of every split share it equally. |
| `C-w >` | `normal` | `evil-window-increase-width` | Make the selected window a column wider; with a count, by that many. |
| `C-w H` | `normal` | `evil-window-move-far-left` | Move the selected window to the far left, at full height. |
| `C-w J` | `normal` | `evil-window-move-very-bottom` | Move the selected window to the very bottom, at full width. |
| `C-w K` | `normal` | `evil-window-move-very-top` | Move the selected window to the very top, at full width. |
| `C-w L` | `normal` | `evil-window-move-far-right` | Move the selected window to the far right, at full height. |
| `C-w R` | `normal` | `evil-window-rotate-upwards` | Rotate the windows: every window moves to the previous place in cyclic order and the first to the last. |
| `C-w S` | `normal` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `C-w U` | `normal` | `winner-redo` | Go forward again to the window configuration winner-undo left. |
| `C-w W` | `normal` | `evil-window-prev` | Select the previous window in cyclic order, wrapping. |
| `C-w _` | `normal` | `evil-window-set-height` | Make the selected window as high as the count says, in lines; without a count, as high as it can be. |
| `C-w b` | `normal` | `evil-window-bottom-right` | Select the bottom right window. |
| `C-w c` | `normal` | `evil-window-delete` | Remove the selected window and give the windows beside it equal sizes. |
| `C-w h` | `normal` | `evil-window-left` | Select the window to the left of the selected one; with a count, that many windows away. |
| `C-w j` | `normal` | `evil-window-down` | Select the window below the selected one; with a count, that many windows away. |
| `C-w k` | `normal` | `evil-window-up` | Select the window above the selected one; with a count, that many windows away. |
| `C-w l` | `normal` | `evil-window-right` | Select the window to the right of the selected one; with a count, that many windows away. |
| `C-w n` | `normal` | `evil-window-new` | Split the selected window and show a new empty buffer, *new*, in the new window below, which is selected. |
| `C-w o` | `normal` | `delete-other-windows` | Make the selected window the only window of the workspace. |
| `C-w p` | `normal` | `evil-window-mru` | Select the window that was selected before this one. |
| `C-w q` | `normal` | `evil-quit` | Remove the selected window (:q). |
| `C-w r` | `normal` | `evil-window-rotate-downwards` | Rotate the windows: every window moves to the next place in cyclic order and the last to the first. |
| `C-w s` | `normal` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `C-w t` | `normal` | `evil-window-top-left` | Select the top left window. |
| `C-w u` | `normal` | `winner-undo` | Go back to the window configuration (splits, sizes, buffers shown) from before the last command that changed it. |
| `C-w v` | `normal` | `evil-window-vsplit` | Split the selected window: a new window to its right shows the same buffer and is selected. |
| `C-w w` | `normal` | `evil-window-next` | Select the next window in cyclic order (top left to bottom right), wrapping. |
| `C-w C-H` | `normal` | `evil-window-move-far-left` | Move the selected window to the far left, at full height. |
| `C-w C-J` | `normal` | `evil-window-move-very-bottom` | Move the selected window to the very bottom, at full width. |
| `C-w C-K` | `normal` | `evil-window-move-very-top` | Move the selected window to the very top, at full width. |
| `C-w C-L` | `normal` | `evil-window-move-far-right` | Move the selected window to the far right, at full height. |
| `C-w C-R` | `normal` | `evil-window-rotate-upwards` | Rotate the windows: every window moves to the previous place in cyclic order and the first to the last. |
| `C-w C-S` | `normal` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `C-w C-W` | `normal` | `evil-window-prev` | Select the previous window in cyclic order, wrapping. |
| `C-w C-_` | `normal` | `evil-window-set-height` | Make the selected window as high as the count says, in lines; without a count, as high as it can be. |
| `C-w C-b` | `normal` | `evil-window-bottom-right` | Select the bottom right window. |
| `C-w C-c` | `normal` | `evil-window-delete` | Remove the selected window and give the windows beside it equal sizes. |
| `C-w C-n` | `normal` | `evil-window-new` | Split the selected window and show a new empty buffer, *new*, in the new window below, which is selected. |
| `C-w C-o` | `normal` | `delete-other-windows` | Make the selected window the only window of the workspace. |
| `C-w C-p` | `normal` | `evil-window-mru` | Select the window that was selected before this one. |
| `C-w C-r` | `normal` | `evil-window-rotate-downwards` | Rotate the windows: every window moves to the next place in cyclic order and the last to the first. |
| `C-w C-s` | `normal` | `evil-window-split` | Split the selected window: a new window below it shows the same buffer and is selected. |
| `C-w C-t` | `normal` | `evil-window-top-left` | Select the top left window. |
| `C-w C-v` | `normal` | `evil-window-vsplit` | Split the selected window: a new window to its right shows the same buffer and is selected. |
| `C-w C-w` | `normal` | `evil-window-next` | Select the next window in cyclic order (top left to bottom right), wrapping. |

## Visual state

| Key | Where | Command | What |
|---|---|---|---|
| `"` | `visual` | `evil-use-register` | Read a register's name for the next command: `"ay` copies the selection into a, `"ap` replaces it with a. |
| `:` | `visual` | `evil-ex` | Read an ex command line (`:`) in the minibuffer and run it: a range, a command and its argument. |
| `<` | `visual` | `evil-shift-left` | Shift the selected lines left by the shift width, as far as they have blanks; with a count that many times; in a block, from the block's left edge. |
| `=` | `visual` | `evil-indent` | Indent the lines the next motion or text object touches, or those of the selection, by the buffer's mode (indent-region). |
| `>` | `visual` | `evil-shift-right` | Shift the selected lines right by the shift width (:set sw), with a count that many times; in a block, at the block's left edge. |
| `A` | `visual` | `evil-append` | Enter insert state after the character at point. |
| `I` | `visual` | `evil-insert` | Enter insert state at point. |
| `J` | `visual` | `evil-join` | Join the line with the next one. |
| `O` | `visual` | `evil-visual-exchange-corners` | In a block, move point to the other corner on the same line; otherwise to the other end of the selection, as o. |
| `P` | `visual` | `evil-visual-paste` | Replace the selection with the register. |
| `S` | `visual` | `evil-surround-region` | Read a character and surround the selection with its pair. |
| `U` | `visual` | `evil-upcase` | Make the selection upper case, or the text the next motion or text object covers (gU). |
| `V` | `visual` | `evil-visual-line` | Select lines: enter linewise visual state, or leave it. |
| `[ s` | `visual` | `jinx-previous` | Go to the start of the previous misspelled word (with a count, the count'th), round to the last at the start of the buffer. |
| `] s` | `visual` | `jinx-next` | Go to the start of the next misspelled word (with a count, the count'th), round to the first at the end of the buffer. |
| `a "` | `visual` | `evil-a-double-quote` | The "-quoted string at or after point, with its quotes. |
| `a '` | `visual` | `evil-a-single-quote` | The '-quoted string at or after point, with its quotes. |
| `a (` | `visual` | `evil-a-paren` | The text enclosed by ( and ), with the brackets. |
| `a )` | `visual` | `evil-a-paren` | The text enclosed by ( and ), with the brackets. |
| `a <` | `visual` | `evil-a-angle` | The text enclosed by < and >, with the brackets. |
| `a >` | `visual` | `evil-a-angle` | The text enclosed by < and >, with the brackets. |
| `a B` | `visual` | `evil-a-curly` | The text enclosed by { and }, with the brackets. |
| `a I` | `visual` | `evil-indent-plus-a-indent-up` | The lines around point indented like its line or deeper and the line above that is indented less, and the blank lines after it or else before it. |
| `a J` | `visual` | `evil-indent-plus-a-indent-up-down` | The lines around point indented like its line or deeper and the lines above and below that are indented less, and the blank lines after it or else before it. |
| `a W` | `visual` | `evil-a-WORD` | The WORD at point, with the blanks next to it. |
| `a [` | `visual` | `evil-a-bracket` | The text enclosed by [ and ], with the brackets. |
| `a ]` | `visual` | `evil-a-bracket` | The text enclosed by [ and ], with the brackets. |
| `a `` | `visual` | `evil-a-back-quote` | The `-quoted string at or after point, with its quotes. |
| `a b` | `visual` | `evil-a-paren` | The text enclosed by ( and ), with the brackets. |
| `a i` | `visual` | `evil-indent-plus-a-indent` | The lines around point indented like its line or deeper, and the blank lines after it or else before it. |
| `a p` | `visual` | `evil-a-paragraph` | The paragraph at point, with the empty lines next to it. |
| `a t` | `visual` | `evil-a-tag` | The HTML or XML element around point, with its tags. |
| `a w` | `visual` | `evil-a-word` | The word at point, with the blanks next to it. |
| `a {` | `visual` | `evil-a-curly` | The text enclosed by { and }, with the brackets. |
| `a }` | `visual` | `evil-a-curly` | The text enclosed by { and }, with the brackets. |
| `c` | `visual` | `evil-change` | Delete the text the next motion or text object covers, or the selection, and enter insert state. |
| `d` | `visual` | `evil-delete` | Delete the text the next motion or text object covers, or the selection, and store it in the register. |
| `g L` | `visual` | `evil-lion-right` | Read a character and align the lines the next motion or text object touches, or the lines of the selection, on it: blanks are added after each of its occurrences so that what follows the character lines up. |
| `g S` | `visual` | `evil-Surround-region` | Read a character and surround the selection with its pair, the delimiters on lines of their own. |
| `g c` | `visual` | `evil-commentary` | Comment or uncomment the lines the next motion or text object touches, or the lines of the selection (gcc for the current line). |
| `g l` | `visual` | `evil-lion-left` | Read a character and align the lines the next motion or text object touches, or the lines of the selection, on it: blanks are added before each of its occurrences so that the character itself lines up. |
| `g q` | `visual` | `evil-fill-and-move` | Fill the lines the next motion or text object touches, or those of the selection, at the fill column, keeping their fill prefix, and move to the last line filled. |
| `g w` | `visual` | `evil-fill` | Fill the lines the next motion or text object touches, or those of the selection, at the fill column, keeping their fill prefix; point stays on its text. |
| `g y` | `visual` | `evil-commentary-yank` | Copy what the next motion or text object covers, or the selection, into the register, then comment or uncomment its lines (gyy for the current line). |
| `i "` | `visual` | `evil-inner-double-quote` | The "-quoted string at or after point, without its quotes. |
| `i '` | `visual` | `evil-inner-single-quote` | The '-quoted string at or after point, without its quotes. |
| `i (` | `visual` | `evil-inner-paren` | The text enclosed by ( and ), without the brackets. |
| `i )` | `visual` | `evil-inner-paren` | The text enclosed by ( and ), without the brackets. |
| `i <` | `visual` | `evil-inner-angle` | The text enclosed by < and >, without the brackets. |
| `i >` | `visual` | `evil-inner-angle` | The text enclosed by < and >, without the brackets. |
| `i B` | `visual` | `evil-inner-curly` | The text enclosed by { and }, without the brackets. |
| `i I` | `visual` | `evil-indent-plus-i-indent-up` | The lines around point indented like its line or deeper and the line above that is indented less. |
| `i J` | `visual` | `evil-indent-plus-i-indent-up-down` | The lines around point indented like its line or deeper and the lines above and below that are indented less. |
| `i W` | `visual` | `evil-inner-WORD` | The WORD at point, without the blanks next to it. |
| `i [` | `visual` | `evil-inner-bracket` | The text enclosed by [ and ], without the brackets. |
| `i ]` | `visual` | `evil-inner-bracket` | The text enclosed by [ and ], without the brackets. |
| `i `` | `visual` | `evil-inner-back-quote` | The `-quoted string at or after point, without its quotes. |
| `i b` | `visual` | `evil-inner-paren` | The text enclosed by ( and ), without the brackets. |
| `i i` | `visual` | `evil-indent-plus-i-indent` | The lines around point indented like its line or deeper. |
| `i p` | `visual` | `evil-inner-paragraph` | The paragraph at point, without the empty lines next to it. |
| `i t` | `visual` | `evil-inner-tag` | The HTML or XML element around point, without its tags. |
| `i w` | `visual` | `evil-inner-word` | The word at point, without the blanks next to it. |
| `i {` | `visual` | `evil-inner-curly` | The text enclosed by { and }, without the brackets. |
| `i }` | `visual` | `evil-inner-curly` | The text enclosed by { and }, without the brackets. |
| `o` | `visual` | `evil-visual-exchange-ends` | Move point to the other end of the selection. |
| `p` | `visual` | `evil-visual-paste` | Replace the selection with the register. |
| `r` | `visual` | `evil-visual-replace` | Read a character and replace every selected character with it (line breaks stay). |
| `s` | `visual` | `evil-change` | Delete the text the next motion or text object covers, or the selection, and enter insert state. |
| `u` | `visual` | `evil-downcase` | Make the selection lower case, or the text the next motion or text object covers (gu). |
| `v` | `visual` | `evil-visual-char` | Select characters: enter characterwise visual state, or leave it. |
| `x` | `visual` | `evil-delete` | Delete the text the next motion or text object covers, or the selection, and store it in the register. |
| `y` | `visual` | `evil-yank` | Copy the text the next motion or text object covers, or the selection, into the register. |
| `~` | `visual` | `evil-invert-case` | Switch the case of the selection, or of the text the next motion or text object covers (g~). |
| `s-/` | `visual` | `evil-commentary-line` | Comment or uncomment the current line, count lines, or the lines of the selection. |
| `C-v` | `visual` | `evil-visual-block` | Select a rectangle: enter visual block state, or leave it. |

## Insert state

Insert state passes keys to the buffer as text; these are the few it binds. Keys of the
`global` layer (`C-x`, `M-x`, `C-h`) work here too.

| Key | Where | Command | What |
|---|---|---|---|
| `ESC` | `insert` | `evil-normal-state` | Return to normal state and cancel a pending operator, count or key sequence. |
| `s-/` | `insert` | `evil-commentary-line` | Comment or uncomment the current line, count lines, or the lines of the selection. |
| `C-w` | `insert` | `evil-delete-backward-word` | Delete the word before point, as C-w does in Vim's insert state. |
| `C-r` | `insert` | `evil-paste-from-register` | Read a register's name and insert its text at point (`C-r a`, `C-r "`, `C-r +`); `C-r C-w` the word at point of the buffer below. In a prompt too. |

## Prompts

In the minibuffer, in insert state.

| Key | Where | Command | What |
|---|---|---|---|
| `RET` | `minibuffer` | `exit-minibuffer` | Accept the selected candidate, or the input when no candidate is selected and the prompt takes any input. |
| `TAB` | `minibuffer` | `minibuffer-complete` | Replace the input with the selected candidate. |
| `DEL` | `minibuffer` | `minibuffer-delete-char-or-directory` | Delete the character before point; at the end of a file name that ends in /, delete its last directory instead (vertico-directory-delete-char). |
| `<up>` | `minibuffer` | `minibuffer-previous-candidate` | Select the previous candidate, wrapping at the start. |
| `<down>` | `minibuffer` | `minibuffer-next-candidate` | Select the next candidate, wrapping at the end. |
| `M-A` | `minibuffer` | `marginalia-cycle` | Cycle the annotations of the open prompt's category between detailed, brief and none, as marginalia's marginalia-cycle does. |
| `M-n` | `minibuffer` | `next-history-element` | Replace the input with the next (newer) answer of the prompt's history; past the newest, the input as it was typed. |
| `M-p` | `minibuffer` | `previous-history-element` | Replace the input with the previous (older) answer of the prompt's history, with a count that many answers back. |
| `s-DEL` | `minibuffer` | `delete-minibuffer-contents` | Delete everything typed in the prompt. |
| `M-RET` | `minibuffer` | `exit-minibuffer-with-input` | Accept the input as typed, whatever is selected. |
| `M-DEL` | `minibuffer` | `minibuffer-delete-word-or-directory` | Delete the word before point; in a file name, back to the / before it, and at the end of one that ends in /, its last directory (vertico-directory-delete-word). |
| `C-. E` | `minibuffer` | `embark-export` | Leave the prompt and put the candidates it shows into a new buffer, one to a line, in its order: a search's are all its matches, not only those shown. |
| `C-. d` | `minibuffer` | `embark-delete-file` | Leave the prompt and delete the selected file after a yes. |
| `C-. k` | `minibuffer` | `embark-kill-buffer` | Leave the prompt and remove the selected buffer, asking first if it has unsaved changes, as kill-buffer does. |
| `C-. o` | `minibuffer` | `embark-other-window` | Leave the prompt and open the selected file, search match or buffer in another window, as find-file-other-window and switch-to-buffer-other-window do. |
| `C-. r` | `minibuffer` | `embark-rename-file` | Leave the prompt, read a new name for the selected file and rename it. |
| `C-. w` | `minibuffer` | `embark-copy` | Leave the prompt and put the selected candidate on the kill ring: a file's absolute path, a buffer's name, a match's or a line's text. |
| `C-;` | `minibuffer` | `exit-minibuffer` | Accept the selected candidate, or the input when no candidate is selected and the prompt takes any input. |
| `C-c C-e` | `minibuffer` | `embark-export` | Leave the prompt and put the candidates it shows into a new buffer, one to a line, in its order: a search's are all its matches, not only those shown. |
| `C-g` | `minibuffer` | `minibuffer-keyboard-quit` | Abort the prompt and return to the buffer it was opened from. |
| `C-n` | `minibuffer` | `minibuffer-next-candidate` | Select the next candidate, wrapping at the end. |
| `C-p` | `minibuffer` | `minibuffer-previous-candidate` | Select the previous candidate, wrapping at the start. |

## Terminals

In a terminal's normal state (the scrollback):

| Key | Where | Command | What |
|---|---|---|---|
| `s-v` | `terminal` | `terminal-paste` | Paste the last kill into the terminal's program, bracketed if the program asked for bracketed paste, and give it the keyboard. |
| `C-c "` | `terminal` | `terminal-split-below` | Split the selected window below and show the default terminal in the new window. |
| `C-c %` | `terminal` | `terminal-split-right` | Split the selected window to the right and show the default terminal in the new window. |
| `C-c C-b` | `terminal` | `terminal-switch` | Read the name of a terminal of the workspace in the minibuffer and switch to it; a name that is not one starts a new terminal by that name. |
| `C-c C-t` | `terminal` | `terminal-new` | Start a new terminal and switch to it. |
| `C-c C-q` | `terminal` | `terminal-kill` | Kill the terminal's program and its buffer, without asking, also when the program lives in the daemon of terminal sessions. |
| `C-c C-f` | `terminal` | `terminal-other` | Switch to the next terminal of the workspace after this one, or start one if there is none. |
| `C-c C-s` | `terminal` | `terminal-split-below` | Split the selected window below and show the default terminal in the new window. |
| `C-c C-v` | `terminal` | `terminal-split-right` | Split the selected window to the right and show the default terminal in the new window. |
| `C-c C-\` | `terminal` | `terminal-interrupt` | Send SIGINT to what runs in the terminal now (its foreground process group). |
| `C-c C-c` | `terminal` | `terminal-send-ctrl-c` | Send C-c to the terminal's program (C-c itself is the prefix of edom's terminal keys). |
| `C-c C-o` | `terminal` | `terminal-yank-last-output` | Copy the output of the last command to the kill ring: the lines between the last two prompts the shell marked (OSC 133). |
| `C-c C-r` | `terminal` | `terminal-toggle-send-escape` | Toggle where ESC goes in this terminal's insert state: to the program always, or (the default) to the program only while it is on the alternate screen. |
| `A` | `terminal` | `terminal-append-line` | Give the keyboard back to the terminal's program, its cursor moved to the end of the input when point is on the shell's input line; elsewhere point goes to the cursor. |
| `I` | `terminal` | `terminal-insert-line` | Give the keyboard back to the terminal's program, its cursor moved to the start of the input, after the prompt when point is on the shell's input line; elsewhere point goes to the cursor. |
| `P` | `terminal` | `terminal-paste-before` | Paste the last kill into the shell's input at point (the shell's cursor is moved there first when point is on the input line), staying in normal state. |
| `[ [` | `terminal` | `terminal-previous-marked-prompt` | Move to the previous row the shell marked as a prompt (OSC 133), count times. |
| `] ]` | `terminal` | `terminal-next-marked-prompt` | Move to the next row the shell marked as a prompt (OSC 133), count times. |
| `a` | `terminal` | `terminal-append` | Give the keyboard back to the terminal's program, its cursor moved after point when point is on the shell's input line; elsewhere point goes to the cursor. |
| `g o` | `terminal` | `terminal-yank-last-output` | Copy the output of the last command to the kill ring: the lines between the last two prompts the shell marked (OSC 133). |
| `g x` | `terminal` | `terminal-follow-link` | Open the link at point as browse-url does: the hyperlink (OSC 8) a program made of the text, or the http or https URL the text shows, over the rows it wraps onto. Given an address and the text shown for it, as a click gives them, opens that. |
| `i` | `terminal` | `terminal-insert` | Give the keyboard back to the terminal's program. |
| `p` | `terminal` | `terminal-paste-after` | Paste the last kill into the shell's input after point (the shell's cursor is moved there first when point is on the input line), staying in normal state. |
| `u` | `terminal` | `terminal-undo` | Undo in the shell's line editor: sends C-_ (readline's and zsh's undo). |
| `RET` | `terminal` | `terminal-ret` | Open the http or https link at point as browse-url does. With no link there, or with a count, move down to the first non-blank character of the next line, as evil-ret does. |
| `ESC` | `terminal` | `terminal-normal-escape` | ESC in a terminal's normal state: with a count, cancel it as evil's ESC does; otherwise, while a full-screen program or one of terminal-escape-programs (such as Claude Code) runs, send ESC to it, so that ESC ESC from insert state interrupts Claude Code. |
| `C-j` | `terminal` | `terminal-next-prompt` | Move to the next shell prompt (count times): a row the shell marked as a prompt (OSC 133), or a line that starts with > or ❯ (Claude Code, Pure). |
| `C-k` | `terminal` | `terminal-previous-prompt` | Move to the previous shell prompt (count times): a row the shell marked as a prompt (OSC 133), or a line that starts with > or ❯ (Claude Code, Pure). |
| `C-n` | `terminal` | `terminal-next-prompt` | Move to the next shell prompt (count times): a row the shell marked as a prompt (OSC 133), or a line that starts with > or ❯ (Claude Code, Pure). |
| `C-p` | `terminal` | `terminal-previous-prompt` | Move to the previous shell prompt (count times): a row the shell marked as a prompt (OSC 133), or a line that starts with > or ❯ (Claude Code, Pure). |

In its insert state, keys go to the program unless bound here:

| Key | Where | Command | What |
|---|---|---|---|
| `ESC` | `terminal-insert` | `terminal-escape` | ESC in a terminal: while a full-screen program runs on the alternate screen (vim, less) it goes to the program; otherwise, and always for the programs of terminal-escape-programs (such as Claude Code), it leaves insert state for the scrollback, where ESC goes to such a program. |
| `S-RET` | `terminal-insert` | `terminal-send-newline` | Send a literal newline (C-j) to the terminal's program: a new line in a multi-line prompt (OpenCode, Claude Code) without submitting it. |
| `s-c` | `terminal-insert` | `copy-selection` | Copy what is selected (the visual selection, of any kind) to the kill ring and the system clipboard, and leave visual state, as y does (Command-C). |
| `s-v` | `terminal-insert` | `terminal-paste` | Paste the last kill into the terminal's program, bracketed if the program asked for bracketed paste, and give it the keyboard. |
| `s-x` | `terminal-insert` | `cut-selection` | Cut what is selected to the kill ring and the system clipboard, as d does (Command-X). |
| `M-x` | `terminal-insert` | `execute-extended-command` | Read a command name in the minibuffer and run that command, with the prefix argument given to this one. |
| `M-RET` | `terminal-insert` | `terminal-send-newline` | Send a literal newline (C-j) to the terminal's program: a new line in a multi-line prompt (OpenCode, Claude Code) without submitting it. |
| `C-\` | `terminal-insert` | `toggle-input-method` | Turn the input method of this buffer off, or turn the default one on (default-input-method; asking for it, as set-input-method does, when there is none). |
| `C-c "` | `terminal-insert` | `terminal-split-below` | Split the selected window below and show the default terminal in the new window. |
| `C-c %` | `terminal-insert` | `terminal-split-right` | Split the selected window to the right and show the default terminal in the new window. |
| `C-c C-b` | `terminal-insert` | `terminal-switch` | Read the name of a terminal of the workspace in the minibuffer and switch to it; a name that is not one starts a new terminal by that name. |
| `C-c C-t` | `terminal-insert` | `terminal-new` | Start a new terminal and switch to it. |
| `C-c C-e` | `terminal-insert` | `terminal-send-escape` | Send ESC to the terminal's program, whatever ESC itself would do: Claude Code's interrupt from insert state. |
| `C-c C-q` | `terminal-insert` | `terminal-kill` | Kill the terminal's program and its buffer, without asking, also when the program lives in the daemon of terminal sessions. |
| `C-c C-f` | `terminal-insert` | `terminal-other` | Switch to the next terminal of the workspace after this one, or start one if there is none. |
| `C-c C-s` | `terminal-insert` | `terminal-split-below` | Split the selected window below and show the default terminal in the new window. |
| `C-c C-v` | `terminal-insert` | `terminal-split-right` | Split the selected window to the right and show the default terminal in the new window. |
| `C-c C-c` | `terminal-insert` | `terminal-send-ctrl-c` | Send C-c to the terminal's program (C-c itself is the prefix of edom's terminal keys). |
| `C-c C-n` | `terminal-insert` | `terminal-normal-state` | Leave the terminal's insert state for the scrollback, whatever runs in it: normal state with evil, the buffer's own keys without. |
| `C-c C-r` | `terminal-insert` | `terminal-toggle-send-escape` | Toggle where ESC goes in this terminal's insert state: to the program always, or (the default) to the program only while it is on the alternate screen. |

## Directory buffers

| Key | Where | Command | What |
|---|---|---|---|
| `+` | `dired` | `dired-create-directory` | Read the name of a directory in the minibuffer and create it, with the directories above it that are missing. |
| `-` | `dired` | `dired-up-directory` | Show the parent directory in dired, with point on this one. |
| `C` | `dired` | `dired-do-copy` | Copy the marked entries, or the entry at point: read the target in the minibuffer, as dired-do-rename does. |
| `D` | `dired` | `dired-do-delete` | Delete the marked entries, or the entry at point if none is marked, after a yes. |
| `R` | `dired` | `dired-do-rename` | Rename or move the marked entries, or the entry at point: read the target in the minibuffer. |
| `U` | `dired` | `dired-unmark-all-marks` | Remove every mark and deletion flag. |
| `Y` | `dired` | `dired-copy-filename-as-kill` | Put the names of the marked entries, or of the entry at point, on the kill ring, separated by spaces. |
| `^` | `dired` | `dired-up-directory` | Show the parent directory in dired, with point on this one. |
| `d` | `dired` | `dired-flag-file-deletion` | Flag the entry at point (with a count, that many) for deletion by dired-do-flagged-delete, and move to the next. |
| `g f` | `dired` | `dired-find-file` | Open the entry at point: a directory in dired, a file in a buffer visiting it. |
| `g r` | `dired` | `revert-buffer` | Replace the buffer's text with its file's, without asking. |
| `j` | `dired` | `dired-next-line` | Move to the name of the next entry (with a count, that many). |
| `k` | `dired` | `dired-previous-line` | Move to the name of the previous entry (with a count, that many). |
| `m` | `dired` | `dired-mark` | Mark the entry at point (with a count, that many) for the commands that act on marked files, and move to the next. |
| `q` | `dired` | `quit-window` | Show in the selected window the buffer it showed before. |
| `t` | `dired` | `dired-toggle-marks` | Mark the unmarked entries and unmark the marked ones. |
| `u` | `dired` | `dired-unmark` | Remove the mark or deletion flag of the entry at point (with a count, that many) and move to the next. |
| `x` | `dired` | `dired-do-flagged-delete` | Delete the entries flagged for deletion, after a yes. |
| `RET` | `dired` | `dired-find-file` | Open the entry at point: a directory in dired, a file in a buffer visiting it. |

With evil off, the keys are Emacs's dired's:

| Key | Where | Command | What |
|---|---|---|---|
| `n` | `dired-emacs` | `dired-next-line` | Move to the name of the next entry (with a count, that many). |
| `SPC` | `dired-emacs` | `dired-next-line` | Move to the name of the next entry (with a count, that many). |
| `C-n` | `dired-emacs` | `dired-next-line` | Move to the name of the next entry (with a count, that many). |
| `p` | `dired-emacs` | `dired-previous-line` | Move to the name of the previous entry (with a count, that many). |
| `DEL` | `dired-emacs` | `dired-previous-line` | Move to the name of the previous entry (with a count, that many). |
| `C-p` | `dired-emacs` | `dired-previous-line` | Move to the name of the previous entry (with a count, that many). |
| `RET` | `dired-emacs` | `dired-find-file` | Open the entry at point: a directory in dired, a file in a buffer visiting it. |
| `f` | `dired-emacs` | `dired-find-file` | Open the entry at point: a directory in dired, a file in a buffer visiting it. |
| `e` | `dired-emacs` | `dired-find-file` | Open the entry at point: a directory in dired, a file in a buffer visiting it. |
| `^` | `dired-emacs` | `dired-up-directory` | Show the parent directory in dired, with point on this one. |
| `m` | `dired-emacs` | `dired-mark` | Mark the entry at point and move to the next. |
| `u` | `dired-emacs` | `dired-unmark` | Remove the mark or deletion flag of the entry at point and move to the next. |
| `d` | `dired-emacs` | `dired-flag-file-deletion` | Flag the entry at point for deletion and move to the next. |
| `U` | `dired-emacs` | `dired-unmark-all-marks` | Remove every mark and deletion flag. |
| `t` | `dired-emacs` | `dired-toggle-marks` | Mark the unmarked entries and unmark the marked ones. |
| `x` | `dired-emacs` | `dired-do-flagged-delete` | Delete the entries flagged for deletion, after a yes. |
| `D` | `dired-emacs` | `dired-do-delete` | Delete the marked entries, or the entry at point, after a yes. |
| `R` | `dired-emacs` | `dired-do-rename` | Rename or move the marked entries, or the entry at point. |
| `C` | `dired-emacs` | `dired-do-copy` | Copy the marked entries, or the entry at point. |
| `+` | `dired-emacs` | `dired-create-directory` | Create a directory, with the directories above it that are missing. |
| `w` | `dired-emacs` | `dired-copy-filename-as-kill` | Put the names of the marked entries, or of the entry at point, on the kill ring. |
| `g` | `dired-emacs` | `revert-buffer` | Read the directory again, keeping marks and point. |
| `q` | `dired-emacs` | `quit-window` | Show in the selected window the buffer it showed before. |

## git (magit)

`` ` `` shows the log of the git and jj commands run.

| Key | Where | Command | What |
|---|---|---|---|
| `[` | `magit` | `section-backward-sibling` | Move to the previous section at the same level. |
| `]` | `magit` | `section-forward-sibling` | Move to the next section at the same level. |
| `g j` | `magit` | `section-forward-sibling` | Move to the next section at the same level. |
| `g k` | `magit` | `section-backward-sibling` | Move to the previous section at the same level. |
| `g r` | `magit` | `edom-vc-refresh` | Read the buffer again from the repository: runs jj or git. |
| `q` | `magit` | `edom-vc-quit` | Leave a rebase or squash that waits for a destination; otherwise show in the window the buffer it showed before. |
| `RET` | `magit` | `edom-vc-visit` | Show what is at point: a change or commit in its own buffer, a file in a buffer visiting it, a hunk's line in its file. |
| `TAB` | `magit` | `section-toggle` | Fold the section at point, or show it again: its heading stays. |
| `ESC` | `magit` | `edom-vc-quit` | Leave a rebase or squash that waits for a destination; otherwise show in the window the buffer it showed before. |
| `S-TAB` | `magit` | `section-cycle-global` | Show every section, or, when every section is shown, fold each section below the top level to its heading (magit-section-cycle-global). |
| `C-j` | `magit` | `section-forward` | Move to the heading of the next section (a change, a file, a hunk), as magit-section-forward does. |
| `C-k` | `magit` | `section-backward` | Move to the heading of the section point is in, or of the section before, as magit-section-backward does. |
| `C-n` | `magit` | `section-forward` | Move to the heading of the next section (a change, a file, a hunk), as magit-section-forward does. |
| `C-p` | `magit` | `section-backward` | Move to the heading of the section point is in, or of the section before, as magit-section-backward does. |
| `-` | `magit` | `magit-reverse` | Reverse the hunk or file at point in the working tree after a yes (git apply --reverse); on a commit, revert its changes without committing. |
| `+` | `magit` | `magit-diff-more-context` | Show more lines of context around each change (a prefix argument says how many more), and read the diff again. |
| `=` | `magit` | `magit-diff-less-context` | Show fewer lines of context around each change, and read the diff again. |
| `0` | `magit` | `evil-beginning-of-line` | Move to the start of the line. After a count has been started, 0 is a digit instead. |
| `D` | `magit` | `magit-diff-refresh` | The menu of the diff shown (magit-diff-refresh): change its arguments and g reads it again with them, s also makes them the repository's; t toggles refinement; +, = and 0 change the context. |
| `g d` | `magit` | `magit-jump-to-diffstat-or-diff` | On a file of the diffstat, go to its diff; elsewhere, go to the diffstat. |
| `C-RET` | `magit` | `magit-diff-visit-worktree-file` | Visit the working tree's file at point, at the line of the hunk at point, whatever the diff compares. |
| `C-x 4 RET` | `magit` | `magit-diff-visit-file-other-window` | magit-diff-visit-file, in another window. |
| `?` | `magit` | `magit-dispatch` | magit-dispatch: every menu and the staging commands, with their keys. |
| `A` | `magit` | `magit-cherry-pick` | The cherry-pick menu (magit-cherry-pick). |
| `F` | `magit` | `magit-pull` | The pull menu (magit-pull). |
| `O` | `magit` | `magit-reset` | The reset menu (magit-reset): soft, mixed, hard (asks first) and more, to the commit at point or a revision read. |
| `P` | `magit` | `magit-push` | The push menu (magit-push). |
| `S` | `magit` | `magit-stage-modified` | Stage every change to a tracked file (git add -u). |
| `U` | `magit` | `magit-unstage-all` | Unstage everything (git reset). |
| `_` | `magit` | `magit-revert` | The revert menu (magit-revert). |
| `a` | `magit` | `magit-apply` | Apply the thing at point: a stash (kept), or a commit's changes without committing. |
| `b` | `magit` | `magit-branch` | The branch menu (magit-branch): check out, create, spin off, rename, reset and delete branches. |
| `c` | `magit` | `magit-commit` | The commit menu (magit-commit): commit, amend, extend, reword, fixup and squash, with switches such as -a (--all) toggled first. |
| `d` | `magit` | `magit-diff` | The diff menu (magit-diff): its arguments (-- files, -b, -w, -U context, -W, -A algorithm, -M, -C, -i, -s stat), remembered for the repository, and d dwim, r a range, p two files, u unstaged, s staged, w the working tree against a commit, c a commit, t a stash. |
| `f` | `magit` | `magit-fetch` | The fetch menu (magit-fetch). |
| `h` | `magit` | `magit-dispatch` | magit-dispatch: every menu and the staging commands, with their keys. |
| `l` | `magit` | `magit-log` | The log menu (magit-log), with the limit and filters toggled first. |
| `m` | `magit` | `magit-merge` | The merge menu (magit-merge); while merging, commit or abort the merge. |
| `p` | `magit` | `magit-push` | The push menu (magit-push). |
| `r` | `magit` | `magit-rebase` | The rebase menu (magit-rebase): onto the upstream or elsewhere, interactively from the commit at point; while rebasing, continue, skip, edit the list or abort. |
| `s` | `magit` | `magit-stage` | Stage the hunk or file at point; on Unstaged changes every tracked file, on Untracked files every one of them (git add, git apply --cached). |
| `t` | `magit` | `magit-tag` | The tag menu (magit-tag). |
| `u` | `magit` | `magit-unstage` | Unstage the hunk or file at point; on Staged changes everything (git reset, git apply --cached --reverse). |
| `x` | `magit` | `magit-discard` | Throw away the hunk or file at point after a yes: an unstaged change goes back to what is staged, a staged hunk goes from the index and the file, an untracked file is deleted. |
| `z` | `magit` | `magit-stash` | The stash menu (magit-stash): stash, apply, pop, drop, list. |
| `!` | `magit` | `magit-run` | The run menu (magit-run). |
| `%` | `magit` | `magit-worktree` | The worktree menu (magit-worktree). |
| `'` | `magit` | `magit-submodule` | The submodule menu (magit-submodule). |
| `1` | `magit` | `section-show-level-1` | Show the section at point, or each the region covers, and what is around it down to level 1, and fold what is deeper (magit-section-show-level-1). |
| `2` | `magit` | `section-show-level-2` | Show the section at point, or each the region covers, and what is around it down to level 2, and fold what is deeper (magit-section-show-level-2). |
| `3` | `magit` | `section-show-level-3` | Show the section at point, or each the region covers, and what is around it down to level 3, and fold what is deeper (magit-section-show-level-3). |
| `4` | `magit` | `section-show-level-4` | Show the section at point, or each the region covers, and what is around it down to level 4, and fold what is deeper (magit-section-show-level-4). |
| `B` | `magit` | `magit-bisect` | The bisect menu (magit-bisect). |
| `C` | `magit` | `magit-clone` | The clone menu (magit-clone). |
| `H` | `magit` | `magit-describe-section` | Say what the section at point is. |
| `I` | `magit` | `magit-init` | Create a repository in a directory read, and show its status. |
| `J` | `magit` | `magit-display-repository-buffer` | Show another of magit's buffers of this repository, read by name. |
| `K` | `magit` | `magit-file-untrack` | Stop tracking a file read (the one at point first), or those of the region; the files stay (git rm --cached). |
| `L` | `magit` | `magit-log-refresh` | The menu of the log shown (magit-log-refresh): change its arguments and g reads it again with them. |
| `M` | `magit` | `magit-remote` | The remote menu (magit-remote): add, rename and remove remotes, and their variables. |
| `Q` | `magit` | `magit-git-command` | Run git with arguments read, in the repository; ` shows what it said. |
| `R` | `magit` | `magit-file-rename` | Rename or move a tracked file (git mv). |
| `T` | `magit` | `magit-notes` | The notes menu (magit-notes). |
| `V` | `magit` | `evil-visual-line` | Select lines: enter linewise visual state, or leave it. |
| `W` | `magit` | `magit-patch` | The patch menu (magit-patch). |
| `X` | `magit` | `magit-file-untrack` | Stop tracking a file read (the one at point first), or those of the region; the files stay (git rm --cached). |
| `Y` | `magit` | `magit-cherry` | Show the commits of a branch that another does not have (git cherry): + for those that are not there, - for those there as another commit. |
| `Z` | `magit` | `magit-worktree` | The worktree menu (magit-worktree). |
| `^` | `magit` | `section-up` | Move to the heading of the section around the one point is in (magit-section-up). |
| `g R` | `magit` | `magit-refresh-all` | Read every view of this repository again. |
| `g h` | `magit` | `section-up` | Move to the heading of the section around the one point is in (magit-section-up). |
| `i` | `magit` | `magit-gitignore` | The ignore menu (magit-gitignore). |
| `o` | `magit` | `magit-reset-quickly` | Reset HEAD and the index to a revision; with a prefix argument the working tree too. |
| `v` | `magit` | `evil-visual-line` | Select lines: enter linewise visual state, or leave it. |
| `w` | `magit` | `magit-am` | The menu of mailed patches (magit-am). |
| `y b` | `magit` | `magit-copy-buffer-revision` | Copy the hash of the commit the buffer shows: a revision's, the second side of a diff's range, else HEAD's. |
| `y r` | `magit` | `magit-show-refs` | Show the branches, remote branches and tags (magit-show-refs); there, the menu of what is shown. |
| `y s` | `magit` | `magit-copy-section-value` | Copy what the section at point is of: a commit's hash (a branch's or tag's too; with a prefix argument its name), a file's path, a stash's name. |
| `y y` | `magit` | `evil-yank-line` | Copy the line into the register. |
| `~` | `magit` | `magit-diff-default-context` | Show git's default lines of context again. |
| `DEL` | `magit` | `magit-diff-show-or-scroll-down` | Show the commit, branch or stash at point in another window; when it is shown, scroll it a page back. |
| `S-SPC` | `magit` | `magit-diff-show-or-scroll-up` | Show the commit, branch or stash at point in another window; when it is shown, scroll it a page on. |
| `S-DEL` | `magit` | `magit-diff-show-or-scroll-down` | Show the commit, branch or stash at point in another window; when it is shown, scroll it a page back. |
| `M-1` | `magit` | `section-show-level-1-all` | Show every section down to level 1, and fold what is deeper (magit-section-show-level-1-all). |
| `M-2` | `magit` | `section-show-level-2-all` | Show every section down to level 2, and fold what is deeper (magit-section-show-level-2-all). |
| `M-3` | `magit` | `section-show-level-3-all` | Show every section down to level 3, and fold what is deeper (magit-section-show-level-3-all). |
| `M-4` | `magit` | `section-show-level-4-all` | Show every section down to level 4, and fold what is deeper (magit-section-show-level-4-all). |
| `M-n` | `magit` | `section-forward-sibling` | Move to the next section at the same level. |
| `M-p` | `magit` | `section-backward-sibling` | Move to the previous section at the same level. |
| `M-w` | `magit` | `magit-copy-buffer-revision` | Copy the hash of the commit the buffer shows: a revision's, the second side of a diff's range, else HEAD's. |
| `C-b` | `magit` | `scroll-down-command` | Scroll the view backward by a screenful, or by the prefix argument in lines. |
| `C-f` | `magit` | `scroll-up-command` | Scroll the view forward by a screenful, or by the prefix argument in lines. |

## jj

| Key | Where | Command | What |
|---|---|---|---|
| `[` | `jj` | `section-backward-sibling` | Move to the previous section at the same level. |
| `]` | `jj` | `section-forward-sibling` | Move to the next section at the same level. |
| `g j` | `jj` | `section-forward-sibling` | Move to the next section at the same level. |
| `g k` | `jj` | `section-backward-sibling` | Move to the previous section at the same level. |
| `g r` | `jj` | `edom-vc-refresh` | Read the buffer again from the repository: runs jj or git. |
| `q` | `jj` | `edom-vc-quit` | Leave a rebase or squash that waits for a destination; otherwise show in the window the buffer it showed before. |
| `RET` | `jj` | `edom-vc-visit` | Show what is at point: a change or commit in its own buffer, a file in a buffer visiting it, a hunk's line in its file. |
| `TAB` | `jj` | `section-toggle` | Fold the section at point, or show it again: its heading stays. |
| `ESC` | `jj` | `edom-vc-quit` | Leave a rebase or squash that waits for a destination; otherwise show in the window the buffer it showed before. |
| `S-TAB` | `jj` | `section-cycle-global` | Show every section, or, when every section is shown, fold each section below the top level to its heading (magit-section-cycle-global). |
| `C-j` | `jj` | `section-forward` | Move to the heading of the next section (a change, a file, a hunk), as magit-section-forward does. |
| `C-k` | `jj` | `section-backward` | Move to the heading of the section point is in, or of the section before, as magit-section-backward does. |
| `C-n` | `jj` | `section-forward` | Move to the heading of the next section (a change, a file, a hunk), as magit-section-forward does. |
| `C-p` | `jj` | `section-backward` | Move to the heading of the section point is in, or of the section before, as magit-section-backward does. |
| `?` | `jj` | `majutsu-dispatch` | majutsu-dispatch: every jj command and menu with its key. |
| `A` | `jj` | `majutsu-new-with-after` | Start a new change after the change at point, before its children (jj new --insert-after). |
| `C` | `jj` | `majutsu-commit` | Edit the working copy's description in a buffer; C-c C-c finishes the change with it and starts a new one on top (jj commit). |
| `D` | `jj` | `majutsu-diff-dwim` | Show what the change at point did, or the changes in the region together: their description and diff. In a buffer of diffs, read what it shows again. From the diff menu, show what is picked there. |
| `C-RET` | `jj` | `majutsu-diff-visit-worktree-file` | Visit the working copy's file at point, at the line of the hunk at point. |
| `F` | `jj` | `majutsu-git-fetch-transient` | The fetch menu (majutsu-git-fetch-transient). |
| `I` | `jj` | `majutsu-new-with-before` | Start a new change before the change at point (jj new --insert-before). |
| `L` | `jj` | `majutsu-log-transient` | Open the menu of the log's arguments (its revset, limit, order, graph and files), as the log has them; in the operation log and an evolution, of theirs. |
| `O` | `jj` | `majutsu-new-dwim` | Start a new change on top of the change at point, or of every change in the region, and make it the working copy (jj new). With a prefix argument, open the menu of new changes. |
| `P` | `jj` | `majutsu-git-push-transient` | The push menu (majutsu-git-push-transient). |
| `R` | `jj` | `majutsu-restore` | Undo the changes of the change at point to the file at point, or all of them, after a yes (jj restore --changes-in). |
| `S` | `jj` | `majutsu-split` | The split menu (majutsu-split). |
| `X` | `jj` | `majutsu-op-transient` | The operation menu (majutsu-op-transient): the operation log, undo, redo, restore and revert. |
| `a` | `jj` | `majutsu-absorb` | The absorb menu (majutsu-absorb): move each change of the change at point into the ancestor that last touched its lines. |
| `b` | `jj` | `majutsu-bookmark` | The bookmark menu (majutsu-bookmark). |
| `c` | `jj` | `majutsu-describe` | Edit the description of the change at point in a buffer; C-c C-c describes the change with it (jj describe), C-c C-k leaves it. |
| `d` | `jj` | `majutsu-diff` | Show the change at point (or the working copy): its description and its diff; with the region on two changes or more in the log, the diff from the oldest to the newest. |
| `e` | `jj` | `majutsu-edit-changeset` | Make the change at point the working copy (jj edit). Buffers of files that change are reverted. With a prefix argument, an immutable change too. |
| `f` | `jj` | `majutsu-git-fetch-transient` | The fetch menu (majutsu-git-fetch-transient). |
| `i` | `jj` | `majutsu-ignore` | Read a pattern, starting with the file at point, and add it to the .gitignore at the root of the workspace. |
| `o` | `jj` | `majutsu-new` | Start a new change on top of the change at point and make it the working copy (jj new). |
| `r` | `jj` | `majutsu-rebase` | The rebase menu (majutsu-rebase): pick what moves, then the destination in the log. |
| `s` | `jj` | `majutsu-squash` | The squash menu (majutsu-squash). |
| `u` | `jj` | `majutsu-undo` | Undo the last jj operation after a yes (jj undo); the question says what it was. |
| `x` | `jj` | `majutsu-delete-thing` | Delete what is at point, after a yes: abandon a change (every change in the region), delete a bookmark or a tag, forget a workspace. |
| `z M` | `jj` | `section-hide-children` | Fold each section in the section at point to its heading. |
| `z R` | `jj` | `section-show-children` | Show the section at point and each section in it. |
| `z a` | `jj` | `section-toggle` | Fold the section at point, or show it again: its heading stays. |
| `z c` | `jj` | `section-hide` | Fold the section at point to its heading. |
| `z o` | `jj` | `section-show` | Show the body of the section at point. |
| `C-r` | `jj` | `majutsu-redo` | Redo the operation the last majutsu-undo undid (jj redo). |
| `!` | `jj` | `majutsu-command` | The menu that runs a command line (majutsu-command). |
| `*` | `jj` | `majutsu-workspace` | The workspace menu (majutsu-workspace). |
| `>` | `jj` | `majutsu-sparse` | The menu of sparse patterns (majutsu-sparse). |
| `_` | `jj` | `majutsu-revert` | The revert menu: V makes a change that undoes the ones picked (r), onto (o), after (a) or before (b) another. |
| `M-1` | `jj` | `section-show-level-1-all` | Show every section down to level 1, and fold what is deeper (magit-section-show-level-1-all). |
| `M-2` | `jj` | `section-show-level-2-all` | Show every section down to level 2, and fold what is deeper (magit-section-show-level-2-all). |
| `M-3` | `jj` | `section-show-level-3-all` | Show every section down to level 3, and fold what is deeper (magit-section-show-level-3-all). |
| `M-4` | `jj` | `section-show-level-4-all` | Show every section down to level 4, and fold what is deeper (magit-section-show-level-4-all). |
| `M-n` | `jj` | `section-forward-sibling` | Move to the next section at the same level. |
| `M-p` | `jj` | `section-backward-sibling` | Move to the previous section at the same level. |
| `C-/` | `jj` | `majutsu-undo` | Undo the last jj operation after a yes (jj undo); the question says what it was. |
| `C-?` | `jj` | `majutsu-redo` | Redo the operation the last majutsu-undo undid (jj redo), after a yes. |
| `C-c TAB` | `jj` | `section-cycle` | Show a little more of the section at point each time: its children's headings, theirs, everything; then fold it (magit-section-cycle). |
| `C-x 4 RET` | `jj` | `majutsu-diff-visit-file-other-window` | Visit the file at point, at the line of the hunk at point, in the side of the diff the line is on, in another window. |

## Other buffers

Web pages, PDFs, Agda files, the undo tree, `*Help*` and the other kinds of buffer bring
layers of their own. Open one and press `C-h m` for its keys.

A keyboard macro's edit buffer (`*Edit Macro*`, from `C-x C-k e`) has the layer
`edmacro-mode`: `C-c C-c` (`Z Z` in normal state) stores the keys (`edmacro-finish-edit`),
`C-c C-k` (`Z Q`) leaves the macro as it was (`edmacro-abort`). Keyboard macros are
docs/spec/input/kmacro.md; `M-x` runs the rest of Emacs's macro commands by name:
`kmacro-call-macro`, `call-last-kbd-macro`, `kmacro-view-macro`, `name-last-kbd-macro`,
`insert-kbd-macro`, `consult-kmacro`.

## LaTeX and PDFs

A buffer in `latex-mode` has AUCTeX's keys in `LaTeX-mode-map`, the keymap of the
`edom-latex` package's minor mode `edom-latex-mode`, on in every LaTeX buffer once the
package has loaded (a Lisp package the init declares with `use-package`); they work in every
evil state, as in AUCTeX. evil-collection binds no LaTeX keys, so `LaTeX-mode-map/normal` is
empty for yours (`(localleader LaTeX-mode-map "c" TeX-command-master)` in the package's
`#:config`). A PDF buffer's SyncTeX keys are the core's
(docs/spec/web/pdf.md R125); evil-collection binds no SyncTeX key for pdf-tools either.

| Key | Layer | Command | What |
|---|---|---|---|
| `C-c C-c` | `LaTeX-mode-map` | `TeX-command-master` | Build the document (latexmk, or tectonic) |
| `C-c C-a` | `LaTeX-mode-map` | `TeX-command-run-all` | Build it, then show the PDF at point |
| `C-c C-v` | `LaTeX-mode-map` | `TeX-view` | Show the PDF beside, its cursor at point's line |
| `C-c C-g` | `LaTeX-mode-map` | `pdf-sync-forward-search` | The same: pdf-sync's key |
| `C-c C-k` | `LaTeX-mode-map` | `TeX-kill-job` | Stop the build |
| `` C-c ` `` | `LaTeX-mode-map` | `TeX-next-error` | Visit the next error of the last build |
| `C-c C-l` | `LaTeX-mode-map` | `TeX-recenter-output-buffer` | Show what the build printed |
| `RET` | `compilation-mode-map` | `compile-goto-error` | In `*TeX errors*` (`M-x TeX-error-overview`, from `compilation-mode`): visit the error |
| `g d` | `pdf/normal` | `pdf-sync-backward-search` | In a PDF: visit the source line of the text at the cursor |
| `C-c C-g` | `pdf` | `pdf-sync-backward-search` | The same, in every state |
| Command-click | the PDF's view | `pdf-sync-backward-search-mouse` | Visit the source line of the place clicked |

A PDF buffer shows its file again when a build (or anything) rewrites it, on the same page,
while `global-auto-revert-mode` is on (the default); `SPC b r` (`revert-buffer`) does it at
once.

## Keys of edom's own Lisp

edom's default Lisp (`lisp/init/`) binds two keys when the runtime starts, on a page in
normal state. They are not in the tables above, which come from the core alone.

| Key | Layer | Command | Written in |
|---|---|---|---|
| `] ]`, `[ [` | `page/normal` | `page-next-heading`, `page-previous-heading` | control Lisp (`lisp/init/page-commands.rkt`) |

`page-outline` and `zap-element` have no key; `M-x` runs them. Emacs keeps `C-c` followed by a
letter for users, and edom's own Lisp binds none. The examples in `lisp/examples/`, which the
tests and the bench load and the app does not, bind some, as an init file might:

| Key | Layer | Command | Written in |
|---|---|---|---|
| `C-c u` | `global` | `upcase-word` | control Lisp (`lisp/examples/commands.rkt`) |
| `C-c s` | `global` | `snake-case-word` | Elisp over s.el (`lisp/examples/elisp-commands.rkt`) |
| `C-c d` | `global` | `reverse-words-line` | Elisp over dash.el (`lisp/examples/elisp-commands.rkt`) |
| `C-c n`, `C-c p` | `page` | `page-next-heading`, `page-previous-heading` | `lisp/examples/page-keys.rkt` |
| `C-c o` | `page` | `page-outline` | `lisp/examples/page-keys.rkt` |
| `C-c z` | `page` | `zap-element` | `lisp/examples/page-keys.rkt` |
