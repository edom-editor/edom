//! Evil: vim-style modal editing built on the keymap layers.
//!
//! Each state is a set of keymap layers above `global`, switched on and off as the state
//! changes. Every key resolves to a named command in the command registry, so `describe-key`
//! explains evil keys like any other. Evil is off in a new [`Editor`]; [`Editor::set_evil`]
//! turns it on. See docs/design/decisions/evil.md.
//!
//! - [`motion`] and [`textobj`] are pure functions over a buffer.
//! - `commands` registers the commands and their bindings, and holds the operators.
//! - `surround`, [`comment`] and `align` are the add-ons most evil configurations
//!   have (evil-surround, evil-commentary, evil-lion): operators on the same machinery.
//! - This file holds the state and the hooks the editor's key dispatch calls.

pub(crate) mod align;
mod block;
mod block_insert;
pub(crate) mod commands;
pub mod expression;
pub(crate) mod leader;
pub(crate) mod toggle;
pub(crate) use commands::{paste_or_replace, selection_operate};
pub mod comment;
pub mod ex;
pub(crate) mod marks;
pub mod motion;
pub mod registers;
pub(crate) mod repeat;
pub use repeat::RepeatType;
mod surround;
pub mod tex;
mod tex_commands;
pub mod textobj;

use std::collections::HashMap;

use edom_protocol::{BufferId, Key, KeyChord, NamedKey};

use crate::editor::{Editor, KeyOutcome, Resolved};
use crate::keymap::Lookup;
use crate::txn::TxnKind;

use motion::Find;

/// Motions, counts, `ESC` and scrolling. On in normal and visual state and while an operator
/// is pending.
pub const EVIL_MOTION_LAYER: &str = "evil-motion";
/// On in normal state, off while an operator is pending.
pub const EVIL_NORMAL_LAYER: &str = "evil-normal";
/// On in visual state.
pub const EVIL_VISUAL_LAYER: &str = "evil-visual";
/// On after an operator key (`d`, `c`, `y`) until its motion or text object arrives.
pub const EVIL_OPERATOR_LAYER: &str = "evil-operator-pending";
/// On in insert state. It binds `ESC` only; everything else falls through to `global`.
pub const EVIL_INSERT_LAYER: &str = "evil-insert";
/// The `SPC` leader map. On in normal and visual state.
pub const EVIL_LEADER_LAYER: &str = "evil-leader";
/// The pseudo-layer reported for the character that `f`, `t` and `r` read.
pub const EVIL_READ_CHAR_LAYER: &str = "evil-read-char";

/// The evil layers sit above the per-buffer layers (100) and below the prefix-argument layer.
pub const EVIL_MOTION_PRECEDENCE: i32 = 200;
/// Precedence of the state layers (normal, visual, operator-pending, insert).
pub const EVIL_STATE_PRECEDENCE: i32 = 210;
/// Precedence of the leader layer.
pub const EVIL_LEADER_PRECEDENCE: i32 = 300;

/// The command that receives the character read after `f`, `t` or `r`.
pub(crate) const CHAR_ARGUMENT: &str = "evil-char-argument";

/// The modal state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvilState {
    Normal,
    Insert,
    /// `v` (characterwise) or `V` (linewise).
    Visual {
        linewise: bool,
    },
    /// `C-v`: a rectangle of columns over a run of lines (EV-0018).
    VisualBlock,
}

impl EvilState {
    /// Whether this is one of the three visual states.
    pub fn is_visual(self) -> bool {
        matches!(self, EvilState::Visual { .. } | EvilState::VisualBlock)
    }
}

/// The columns of a visual block: lines `first..=last`, character columns `[left, right)`.
/// `right` is [`usize::MAX`] after `$`: every line to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Block {
    pub first: usize,
    pub last: usize,
    pub left: usize,
    pub right: usize,
}

impl Block {
    /// Whether the block runs to the end of every line (`$`).
    pub fn to_line_ends(&self) -> bool {
        self.right == usize::MAX
    }

    /// The columns of a line `len` characters long that the block covers, if any: a line
    /// that ends before the block's left edge has none, and one that ends at it has an
    /// empty range.
    pub fn columns(&self, len: usize) -> Option<(usize, usize)> {
        (self.left <= len).then(|| (self.left, self.right.min(len)))
    }
}

/// What is selected: evil's visual selection, or Emacs's region between point and the mark
/// ([`Selection::region`], decision 0141). The renderers, `region-beginning`, Command-C and
/// the commands that act on the selection see both as one thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Selection {
    pub buffer: BufferId,
    /// Where the selection was started.
    pub anchor: usize,
    /// Point: the end that moves.
    pub head: usize,
    pub linewise: bool,
    /// The selected characters are `[start, end)`. A characterwise selection includes the
    /// character under each end. A linewise one covers whole lines, without the last line's
    /// newline. For a block, from its top left corner to its bottom right one.
    pub start: usize,
    pub end: usize,
    /// The rectangle of a visual block selection.
    pub block: Option<Block>,
    /// It is Emacs's region, not a visual selection: `anchor` is the mark, `head` point, and
    /// `[start, end)` the text between them, without the character after the later one. An
    /// active region may be empty.
    pub region: bool,
}

impl Selection {
    /// The part of the line `line`, which starts at `line_start` and is `len` characters
    /// long, that the selection covers, as `[from, to)` in the buffer, and whether the line
    /// break after it is covered too. `None` when no part of the line is selected.
    pub fn on_line(
        &self,
        line: usize,
        line_start: usize,
        len: usize,
    ) -> Option<(usize, usize, bool)> {
        let line_end = line_start + len;
        if let Some(block) = self.block {
            if line < block.first || line > block.last {
                return None;
            }
            let (from, to) = block.columns(len)?;
            return Some((line_start + from, line_start + to, false));
        }
        if self.linewise {
            return (self.start..=self.end)
                .contains(&line_start)
                .then_some((line_start, line_end, true));
        }
        if !(self.start <= line_end && self.end > line_start) {
            return None;
        }
        let from = self.start.max(line_start);
        let to = self.end.min(line_end);
        Some((from, to, self.end > line_end))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operator {
    Delete,
    Change,
    Yank,
    /// `ys`: surround what the motion covers with a pair read afterwards. `yS` puts the
    /// pair on lines of its own.
    Surround {
        newlines: bool,
    },
    /// `gc`: comment or uncomment the lines the motion touches.
    Comment,
    /// `gy`: copy what the motion covers, then comment its lines.
    CommentYank,
    /// `gl` and `gL`: align the lines the motion touches on a character read afterwards.
    Align {
        right: bool,
    },
    /// `gq` and `gw`: fill the lines the motion touches at the fill column (EV-0022). `gw`
    /// keeps point on its text; `gq` leaves it on the last line filled.
    Fill {
        keep: bool,
    },
    /// `=`: indent the lines the motion touches by the buffer's mode.
    Indent,
    /// `gu`, `gU` and `g~`: lower, raise or switch the case of what the motion covers.
    Case(block::Case),
    /// `>` and `<`: shift the lines the motion touches by the shift width.
    Shift {
        right: bool,
    },
}

impl Operator {
    pub(crate) fn command(self) -> &'static str {
        match self {
            Operator::Delete => "evil-delete",
            Operator::Change => "evil-change",
            Operator::Yank => "evil-yank",
            Operator::Surround { newlines: false } => "evil-surround-region",
            Operator::Surround { newlines: true } => "evil-Surround-region",
            Operator::Comment => "evil-commentary",
            Operator::CommentYank => "evil-commentary-yank",
            Operator::Align { right: false } => "evil-lion-left",
            Operator::Align { right: true } => "evil-lion-right",
            Operator::Fill { keep: false } => "evil-fill-and-move",
            Operator::Fill { keep: true } => "evil-fill",
            Operator::Indent => "evil-indent",
            Operator::Case(block::Case::Lower) => "evil-downcase",
            Operator::Case(block::Case::Upper) => "evil-upcase",
            Operator::Case(block::Case::Invert) => "evil-invert-case",
            Operator::Shift { right: true } => "evil-shift-right",
            Operator::Shift { right: false } => "evil-shift-left",
        }
    }

    fn from_command(name: &str) -> Option<Operator> {
        [
            Operator::Delete,
            Operator::Change,
            Operator::Yank,
            Operator::Surround { newlines: false },
            Operator::Surround { newlines: true },
            Operator::Comment,
            Operator::CommentYank,
            Operator::Align { right: false },
            Operator::Align { right: true },
            Operator::Fill { keep: false },
            Operator::Fill { keep: true },
            Operator::Indent,
            Operator::Case(block::Case::Lower),
            Operator::Case(block::Case::Upper),
            Operator::Case(block::Case::Invert),
            Operator::Shift { right: true },
            Operator::Shift { right: false },
        ]
        .into_iter()
        .find(|op| op.command() == name)
    }

    /// Whether the operator treats `w` on a word as `cw` does: the word without the blanks
    /// after it. evil-surround asks for this ("make `ysw` work like `cw`, not `ce`").
    pub(crate) fn changes_words(self) -> bool {
        matches!(self, Operator::Change | Operator::Surround { .. })
    }

    /// The operator key (`d`, `c` or `y`) that, typed while this operator is pending, stands
    /// for the current lines. In evil the last key of an operator's own keys does that: `gcc`
    /// is `gc` on lines, `gyy` is `gy` on lines.
    pub(crate) fn line_key(self) -> Option<Operator> {
        match self {
            Operator::Comment => Some(Operator::Change),
            Operator::CommentYank => Some(Operator::Yank),
            _ => None,
        }
    }

    /// The motion whose key is the last key of the operator's own keys, which typed while
    /// the operator is pending stands for its lines instead (`gww`).
    pub(crate) fn line_motion(self) -> Option<motion::Motion> {
        match self {
            Operator::Fill { keep: true } => Some(motion::Motion::WordForward { big: false }),
            _ => None,
        }
    }
}

impl PendingOp {
    /// The count that multiplies the motion's (`2d3w`). The align operators keep theirs: it
    /// says which occurrence to align, not how far to go.
    pub(crate) fn motion_count(self) -> Option<usize> {
        match self.op {
            Operator::Align { .. } => None,
            _ => self.count,
        }
    }
}

/// An operator waiting for its motion.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingOp {
    pub(crate) op: Operator,
    /// The count typed before the operator.
    pub(crate) count: Option<usize>,
}

/// What the next typed character is for.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CharUse {
    Find {
        forward: bool,
        till: bool,
    },
    Replace,
    /// `r` in visual state: the character for every selected one.
    ReplaceSelection,
    /// `m`: the mark's name.
    SetMark,
    /// `'` (`line`) and `` ` ``: the mark to go to.
    GotoMark {
        line: bool,
    },
    /// `q`: the register to record a keyboard macro into ([`crate::kmacro`]).
    RecordMacro,
    /// `@`: the register whose macro to play.
    ExecuteMacro,
    /// `"`: the register the next command uses.
    UseRegister,
    /// `C-r` in insert state and in a prompt: the register to insert (or `C-w`, the word at
    /// point of the buffer below).
    InsertRegister,
    /// The pair to put around `target` (`ys`, visual `S`).
    SurroundAdd {
        target: Target,
        newlines: bool,
    },
    /// The pair to delete around point (`ds`).
    SurroundDelete,
    /// The pair to change around point (`cs`): first the old one, then the new one.
    SurroundChange {
        old: Option<char>,
    },
    /// The character to align `target` on (`gl`, `gL`).
    Align {
        target: Target,
        right: bool,
    },
    /// Text is being read key by key into [`Evil::line`]: a tag, a function name, a
    /// pattern. `RET` ends it and `DEL` takes a character back.
    Line,
    /// evil-tex's `m`: `t` starts a toggle, any other character sets that mark.
    TexMark,
    /// The toggle after `mt`: `d`, `e`, `m`, `M`, `c`.
    TexToggle,
    /// A key of one of evil-tex's surround maps (after `yse`, `ysd`, `ys;`); `theorem`
    /// after the env map's `t`.
    TexSurround {
        with: SurroundWith,
        map: tex_commands::TexMap,
        theorem: bool,
    },
}

/// What a command that waits for a character will act on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Target {
    Span(commands::Span),
    /// The visual selection as it is when the character arrives.
    Selection,
}

/// Where a surround that needed more than one character goes on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SurroundWith {
    Add {
        span: commands::Span,
        newlines: bool,
        visual: bool,
    },
    Change {
        old: char,
    },
}

/// What the text read key by key is for.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LineUse {
    /// An HTML or XML tag (`ysiw<em>`, `cst`). `>` ends it as well as `RET`.
    Tag(SurroundWith),
    /// A function name (`ysiwf`).
    Function(SurroundWith),
    /// A LaTeX command's name (evil-tex's `ysc`, `csc`).
    TexCommand(SurroundWith),
    /// An environment's name (`x` in evil-tex's env map).
    TexEnv(SurroundWith),
    /// The text to align on (`glip/`).
    Pattern {
        first: usize,
        last: usize,
        right: bool,
        nth: Option<usize>,
    },
}

/// The unit being typed, set aside while a command types keys there and then.
pub(crate) struct SavedUnit {
    keys: Vec<KeyChord>,
    log: usize,
    shown: usize,
    tainted: bool,
    repeat: repeat::Unit,
}

/// Text read key by key in the echo area.
#[derive(Debug, Clone)]
pub(crate) struct LineRead {
    pub(crate) what: LineUse,
    pub(crate) text: String,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CharRead {
    pub(crate) what: CharUse,
    pub(crate) count: Option<usize>,
}

/// Evil's part of the editor state.
///
/// The state and the visual anchor belong to a buffer (EV-0011). `state` and `anchor` are
/// the current buffer's; those of the other buffers wait in `parked` and are swapped in
/// when the current buffer changes ([`Editor::evil_enter_buffer`]). Everything else is the
/// editor's.
#[derive(Debug)]
pub(crate) struct Evil {
    enabled: bool,
    pub(crate) installed: bool,
    /// The state of the current buffer.
    pub(crate) state: EvilState,
    /// The fixed end of the current buffer's visual selection. It means something in visual
    /// state only.
    pub(crate) anchor: usize,
    /// The buffer `state` and `anchor` belong to: the current buffer.
    buffer: BufferId,
    /// State and anchor of every other buffer that is not in normal state. A buffer without
    /// an entry is in normal state, so a buffer never seen starts there.
    parked: HashMap<BufferId, (EvilState, usize)>,
    pub(crate) op: Option<PendingOp>,
    /// Set by a command that leaves the pending operator in place for the next key.
    pub(crate) keep_op: bool,
    pub(crate) read: Option<CharRead>,
    pub(crate) last_find: Option<Find>,
    /// The length of the kill ring when its newest entry was stored linewise. The entry is
    /// linewise only while the ring still has that length.
    pub(crate) linewise_len: Option<usize>,

    /// The keys of the command being typed: everything since the editor was last idle in
    /// normal state. Shown as pending keys and recorded for `.`.
    unit: Vec<KeyChord>,
    /// Length of the transaction log when `unit` started.
    unit_log: usize,
    /// Where the keys shown as in progress begin in `unit`: a unit goes on through visual
    /// state, where each command typed is shown on its own.
    unit_shown: usize,
    /// The unit cannot be repeated (it ran an external or a guarded package's command, typed
    /// into a prompt it did not open, or was a repeat).
    pub(crate) tainted: bool,
    /// `.`: the unit as it is recorded, and the last change (EV-0035).
    pub(crate) repeat: repeat::Repeat,
    /// An insert command's count: the copies of the text typed to make on leaving insert
    /// state, which kind, and where the text began (buffer, position).
    pub(crate) insert_repeat: Option<(usize, repeat::InsertKind, BufferId, usize)>,
    /// Where the text typed in this visit to insert state began (buffer, position): `C-w`
    /// stops there once, as Vim's does.
    pub(crate) insert_start: Option<(BufferId, usize)>,
    /// In replace state (`R`): the characters typed over, newest last (`None` where a
    /// character was added at a line's end), which `DEL` puts back.
    pub(crate) replace: Option<Vec<Option<char>>>,
    /// Set by `evil-repeat`; the replay runs once that command has finished.
    pub(crate) replay: Option<Option<i64>>,
    pub(crate) replaying: bool,
    /// The text being read key by key while `read` is [`CharUse::Line`].
    pub(crate) line: Option<LineRead>,
    /// The last text `gl /` aligned on: what an empty answer means.
    pub(crate) last_pattern: Option<String>,
    /// The length of the kill ring when its newest entry was stored as a block, and the
    /// block's width.
    pub(crate) block_len: Option<(usize, usize)>,
    /// What a block insert (`I`, `A`, `c` on a block) copies to the other lines when insert
    /// state is left.
    pub(crate) block_insert: Option<block_insert::BlockInsert>,
    /// A block insert insert state was left from, to be typed on its other lines once the
    /// command that left it has finished.
    pub(crate) block_replay: Option<block_insert::BlockReplay>,
    /// Vim's marks and the jump list.
    pub(crate) marks: marks::Marks,
    /// The ex command line's state.
    pub(crate) ex: ex::ExState,
    /// The buffers in evil-tex-mode (LaTeX files).
    pub(crate) tex: std::collections::HashSet<BufferId>,
    /// Where the leader and localleader maps are reached (decision 0142).
    pub(crate) leader: leader::LeaderKeys,
    /// Vim's registers besides the unnamed one, which is the kill ring.
    pub(crate) registers: registers::Registers,
    /// The expression register `=` (spec/input/evil.md#R138).
    pub(crate) expression: expression::Expression,
}

impl Default for Evil {
    fn default() -> Evil {
        Evil {
            enabled: false,
            installed: false,
            state: EvilState::Normal,
            anchor: 0,
            buffer: 0,
            parked: HashMap::new(),
            op: None,
            keep_op: false,
            read: None,
            last_find: None,
            linewise_len: None,
            unit: Vec::new(),
            unit_log: 0,
            unit_shown: 0,
            tainted: false,
            repeat: repeat::Repeat::default(),
            insert_repeat: None,
            insert_start: None,
            replace: None,
            replay: None,
            replaying: false,
            line: None,
            last_pattern: None,
            block_len: None,
            block_insert: None,
            block_replay: None,
            marks: marks::Marks::default(),
            ex: ex::ExState::default(),
            expression: expression::Expression::default(),
            tex: std::collections::HashSet::new(),
            leader: leader::LeaderKeys::default(),
            registers: registers::Registers::default(),
        }
    }
}

impl Evil {
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }
}

fn is_escape(chord: KeyChord) -> bool {
    chord.mods.is_empty() && chord.key == Key::Named(NamedKey::Escape)
}

pub(crate) fn digit(chord: KeyChord) -> Option<u32> {
    match chord.key {
        Key::Char(c) if chord.mods.is_empty() => c.to_digit(10),
        _ => None,
    }
}

/// Split a leading count off a key sequence. A leading `0` is a motion, not a count.
fn split_count(keys: &[KeyChord]) -> (Option<i64>, &[KeyChord]) {
    let mut count: Option<i64> = None;
    let mut rest = keys;
    while let [first, tail @ ..] = rest {
        match digit(*first) {
            Some(d) if d != 0 || count.is_some() => {
                let so_far = count.unwrap_or(0);
                count = Some(so_far.saturating_mul(10).saturating_add(i64::from(d)));
                rest = tail;
            }
            _ => break,
        }
    }
    (count, rest)
}

impl Editor {
    // ----- public surface ------------------------------------------------------------------

    /// Turn evil (vim-style modal editing) on or off. It is off in a new editor. Turning it on
    /// puts every buffer in normal state. The first call defines the evil commands and keymap
    /// layers.
    /// Define evil's layers and commands without turning evil on, if that has not been
    /// done: an init file may bind keys in evil's layers before the front end says
    /// whether evil is on (decision 0035).
    pub fn install_evil(&mut self) {
        if !self.evil.installed {
            commands::install(self);
            self.evil.installed = true;
            self.evil_sync_layers();
        }
    }

    pub fn set_evil(&mut self, on: bool) {
        if on && !self.evil.installed {
            commands::install(self);
            self.evil.installed = true;
        }
        self.evil.enabled = on;
        self.evil.state = EvilState::Normal;
        self.evil.buffer = self.current;
        self.evil.parked.clear();
        self.evil.op = None;
        self.evil.read = None;
        self.evil.line = None;
        self.evil.registers.pending = None;
        self.evil.unit.clear();
        self.evil.replay = None;
        self.evil.insert_repeat = None;
        self.evil.insert_start = None;
        self.evil.replace = None;
        self.evil.block_insert = None;
        self.evil.block_replay = None;
        self.held_group = None;
        if self.evil.installed {
            self.evil_sync_layers();
        }
        self.evil_fix_cursor();
        self.which_key_sync();
    }

    /// Whether evil is on.
    pub fn evil_enabled(&self) -> bool {
        self.evil.enabled
    }

    /// The modal state of the current buffer, or `None` when evil is off. While a prompt is
    /// open the current buffer is the minibuffer.
    pub fn evil_state(&self) -> Option<EvilState> {
        self.evil.enabled.then_some(self.evil.state)
    }

    /// The modal state of `buffer`, or `None` when evil is off. Each buffer has its own; one
    /// that has not been current yet is in normal state.
    pub fn evil_state_of(&self, buffer: BufferId) -> Option<EvilState> {
        self.evil.enabled.then(|| self.evil_slot(buffer).0)
    }

    /// State and visual anchor of `buffer`.
    fn evil_slot(&self, buffer: BufferId) -> (EvilState, usize) {
        if buffer == self.evil.buffer {
            (self.evil.state, self.evil.anchor)
        } else {
            self.evil
                .parked
                .get(&buffer)
                .copied()
                .unwrap_or((EvilState::Normal, 0))
        }
    }

    /// The operator command waiting for a motion (`"evil-delete"` after `d`), if any.
    pub fn evil_pending_operator(&self) -> Option<&'static str> {
        self.evil.op.map(|pending| pending.op.command())
    }

    /// Whether an operator is waiting for the keys of its motion or text object, and not
    /// for the character of a find inside it (`d f`).
    pub(crate) fn evil_awaits_motion(&self) -> bool {
        self.evil.enabled && self.evil.op.is_some() && self.evil.read.is_none()
    }

    /// Take the key just typed out of the keys of the command being typed: it was a
    /// question about the sequence (`C-h`), not part of it.
    pub(crate) fn evil_forget_key(&mut self) {
        if self.evil.enabled && self.evil_records() {
            self.evil.unit.pop();
            self.evil_repeat_forget_key();
        }
    }

    /// The visual selection in the current buffer, if that buffer is in visual state.
    pub fn selection(&self) -> Option<Selection> {
        let head = self.buffer(self.current)?.point();
        self.selection_in(self.current, head)
    }

    /// The selection of `buffer` as a window whose point is `head` shows it: the visual
    /// selection, if the buffer is in visual state, else the active region (evil off, or in
    /// insert state). The anchor is the buffer's; the other end is the point of whichever
    /// window looks.
    pub fn selection_in(&self, buffer: BufferId, head: usize) -> Option<Selection> {
        if !self.evil.enabled {
            return self.region_selection(buffer, head);
        }
        let (state, anchor) = self.evil_slot(buffer);
        let linewise = match state {
            EvilState::Visual { linewise } => linewise,
            EvilState::VisualBlock => false,
            EvilState::Insert => return self.region_selection(buffer, head),
            EvilState::Normal => return None,
        };
        let buf = self.buffer(buffer)?;
        let len = buf.len_chars();
        let anchor = anchor.min(len);
        let head = head.min(len);
        let (low, high) = (anchor.min(head), anchor.max(head));
        if state == EvilState::VisualBlock {
            let column = |pos: usize| pos - buf.line_start(buf.line_of(pos));
            let (a, h) = (column(anchor), column(head));
            let (first, last) = (buf.line_of(low), buf.line_of(high));
            // After `$` the block runs to the end of every line.
            let right = if self.goal_column == Some(usize::MAX) {
                usize::MAX
            } else {
                a.max(h) + 1
            };
            let block = Block {
                first,
                last,
                left: a.min(h),
                right,
            };
            let at = |line: usize, col: usize| {
                let start = buf.line_start(line);
                start.saturating_add(col).min(buf.line_end(line))
            };
            return Some(Selection {
                buffer,
                anchor,
                head,
                linewise: false,
                start: at(first, block.left),
                end: at(last, block.right),
                block: Some(block),
                region: false,
            });
        }
        let (start, end) = if linewise {
            (
                buf.line_start(buf.line_of(low)),
                buf.line_end(buf.line_of(high)),
            )
        } else {
            (low, (high + 1).min(len))
        };
        Some(Selection {
            buffer,
            anchor,
            head,
            linewise,
            start,
            end,
            block: None,
            region: false,
        })
    }

    /// The keys typed so far of a command that is not complete: an unfinished key sequence
    /// and, with evil on, a count, a pending operator or a key waiting for its character.
    pub fn keys_in_progress(&self) -> &[KeyChord] {
        // While describe-key reads, only the keys being described are in progress.
        let command_keys = self.evil.enabled
            && self.evil.state != EvilState::Insert
            && !self.describing
            && !self.evil.unit.is_empty();
        if command_keys {
            self.evil
                .unit
                .get(self.evil.unit_shown..)
                .unwrap_or_default()
        } else {
            self.pending_keys()
        }
    }

    // ----- state ---------------------------------------------------------------------------

    /// Whether an unbound printable key types itself: always without evil, and with evil only
    /// in insert state.
    pub(crate) fn inserts_text(&self) -> bool {
        !self.evil.enabled || self.evil.state == EvilState::Insert
    }

    pub fn evil_set_state(&mut self, state: EvilState) {
        let was = self.evil.state;
        if was == EvilState::Insert && state != EvilState::Insert {
            // The copies an insert with a count makes, and a block insert's on the other
            // lines, are made while its undo group is held.
            self.evil_finish_insert_count();
            self.evil.replace = None;
            self.evil.insert_start = None;
            self.evil_finish_block_insert();
            self.evil_note_insert_exit();
            self.evil_insert_ends();
            // The Emacs region is insert state's (decision 0141).
            self.deactivate_mark(self.evil.buffer);
        } else if state != EvilState::Insert {
            self.evil.block_insert = None;
            self.evil.insert_repeat = None;
        }
        if was.is_visual() && !state.is_visual() {
            self.evil_note_visual_marks();
        }
        match state {
            // Everything typed until insert state is left joins the undo step of the command
            // that entered it.
            EvilState::Insert => {
                if was != EvilState::Insert {
                    self.evil_insert_begins();
                }
                if self.held_group.is_none() {
                    let group = match self.active_group {
                        Some(group) => group,
                        None => self.fresh_group(),
                    };
                    self.held_group = Some(group);
                }
            }
            _ if was == EvilState::Insert && !self.evil.replaying => self.held_group = None,
            _ => {}
        }
        if state.is_visual() && !was.is_visual() {
            self.evil.anchor = self.point();
        }
        self.evil.state = state;
        self.evil_sync_layers();
        // Outside any command a block insert left is typed on its other lines now; inside
        // one, once it has finished (`evil_after_command`).
        if self.depth == 0 && self.evil.block_replay.is_some() {
            self.evil_run_block_replay();
        }
    }

    /// Put `buffer`, which need not be current, in `state`.
    pub fn evil_set_state_of(&mut self, buffer: BufferId, state: EvilState) {
        if buffer == self.evil.buffer {
            self.evil_set_state(state);
        } else if state == EvilState::Normal {
            self.evil.parked.remove(&buffer);
        } else if let Some(anchor) = self.buffer(buffer).map(|buf| buf.point()) {
            self.evil.parked.insert(buffer, (state, anchor));
        }
    }

    /// The current buffer is now `buffer`: its state becomes the state keys are read in, and
    /// the state of the buffer left waits for the return there. Called by
    /// [`Editor::set_current`], the one place the current buffer is assigned.
    ///
    /// A pending operator, character read or count does not come along. Insert state's undo
    /// group ends with the visit: what is typed after coming back is a new undo step, so no
    /// step spans a visit elsewhere.
    pub(crate) fn evil_enter_buffer(&mut self, buffer: BufferId) {
        let from = std::mem::replace(&mut self.evil.buffer, buffer);
        if !self.evil.enabled || from == buffer {
            return;
        }
        self.evil.insert_start = None;
        // Going into a prompt and back is part of the unit: `.` answers a prompt its keys
        // opened again (R134). Anything in flight is cancelled all the same (R89).
        let prompt = self.minibuffer_buffer();
        if prompt.is_some() && (prompt == Some(buffer) || prompt == Some(from)) {
            self.evil_cancel_pending();
            self.cancel_prefix();
        } else {
            self.evil_cancel_in_flight();
        }
        let left = (self.evil.state, self.evil.anchor);
        // A removed buffer leaves nothing behind.
        if left.0 != EvilState::Normal && self.buffer(from).is_some() {
            self.evil.parked.insert(from, left);
        }
        let (state, anchor) = self
            .evil
            .parked
            .remove(&buffer)
            .unwrap_or((EvilState::Normal, 0));
        self.evil.state = state;
        self.evil.anchor = anchor;
        self.held_group = match state {
            EvilState::Insert => Some(self.fresh_group()),
            _ => None,
        };
        self.evil_sync_layers();
    }

    /// `buffer` was removed from the tree: forget its state.
    pub(crate) fn evil_forget_buffer(&mut self, buffer: BufferId) {
        self.region_forget_buffer(buffer);
        self.evil.parked.remove(&buffer);
        self.evil.ex.dirs.remove(&buffer);
        if self
            .evil
            .block_insert
            .as_ref()
            .is_some_and(|insert| insert.buffer() == buffer)
        {
            self.evil.block_insert = None;
        }
        if self.evil.enabled && buffer == self.evil.buffer {
            self.evil_cancel_in_flight();
            if self.evil.state != EvilState::Normal {
                self.evil_set_state(EvilState::Normal);
            }
        }
    }

    /// How many buffers other than the current one have a state on record.
    #[cfg(test)]
    fn evil_parked_len(&self) -> usize {
        self.evil.parked.len()
    }

    /// Cancel what is in flight: a pending operator, a pending character read, a typed
    /// count. The keys typed so far are not a change `.` can repeat. Called when keys start
    /// to act somewhere else (another buffer, another window).
    pub(crate) fn evil_cancel_in_flight(&mut self) {
        if !self.evil.enabled {
            return;
        }
        self.evil_cancel_pending();
        self.cancel_prefix();
        if self.evil_records() {
            self.evil.tainted = true;
            // Outside a command nothing will end the unit: the keys so far are abandoned.
            if self.depth == 0 && self.pending.is_empty() {
                self.evil.unit.clear();
            }
        }
    }

    /// Enable exactly the layers that belong to the current state.
    pub(crate) fn evil_sync_layers(&mut self) {
        let on = self.evil.enabled;
        let state = self.evil.state;
        let pending = self.evil.op.is_some();
        let modal = on && state != EvilState::Insert;
        for (layer, active) in [
            (EVIL_MOTION_LAYER, modal),
            (
                EVIL_NORMAL_LAYER,
                on && state == EvilState::Normal && !pending,
            ),
            (EVIL_VISUAL_LAYER, on && state.is_visual()),
            (EVIL_OPERATOR_LAYER, on && pending),
            (EVIL_INSERT_LAYER, on && state == EvilState::Insert),
            (
                EVIL_LEADER_LAYER,
                modal && !pending && !self.evil.leader.moved,
            ),
            (
                leader::EVIL_LEADER_KEY_LAYER,
                modal && !pending && self.evil.leader.moved,
            ),
        ] {
            self.keymaps
                .set_everywhere(layer, active)
                .expect("evil layers are defined");
        }
        self.minibuffer_sync_layers();
    }

    /// Drop a pending operator and a pending character read.
    pub(crate) fn evil_cancel_pending(&mut self) {
        self.evil.read = None;
        self.evil.line = None;
        self.evil.registers.pending = None;
        if self.evil.op.take().is_some() {
            self.evil_sync_layers();
        }
    }

    /// Outside insert state point sits on a character, not after the last one of a line.
    pub(crate) fn evil_fix_cursor(&mut self) {
        if !self.evil.enabled || self.evil.state == EvilState::Insert {
            return;
        }
        let Some(buf) = self.buffer(self.current) else {
            return;
        };
        let point = buf.point();
        let line = buf.line_of(point);
        if point == buf.line_end(line) && point > buf.line_start(line) {
            let _ = self.set_point(self.current, point - 1);
        }
    }

    // ----- key resolution ------------------------------------------------------------------

    /// Whether `chord` is the character a pending `f`, `t` or `r` is waiting for. Any other
    /// key cancels the read.
    pub(crate) fn evil_reads_char(&mut self, chord: KeyChord) -> bool {
        let Some(read) = self.evil.read.filter(|_| self.evil.enabled) else {
            return false;
        };
        if chord.text().is_some() {
            return true;
        }
        // Text read key by key ends with RET and is corrected with DEL; the align operators
        // take RET as their character.
        let named = |key: NamedKey| chord.mods.is_empty() && chord.key == Key::Named(key);
        let taken = match read.what {
            CharUse::InsertRegister => chord == KeyChord::ctrl('w'),
            CharUse::Line => named(NamedKey::Return) || named(NamedKey::Backspace),
            CharUse::Align { .. } => named(NamedKey::Return),
            _ => false,
        };
        if taken {
            return true;
        }
        self.evil.read = None;
        self.evil.line = None;
        false
    }

    pub(crate) fn evil_resolve_char_argument(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
    ) -> Option<Resolved> {
        let reading = self.evil.enabled && self.evil.read.is_some() && buffer == self.current;
        let insert_register = matches!(
            self.evil.read,
            Some(CharRead {
                what: CharUse::InsertRegister,
                ..
            })
        );
        match keys {
            [chord] if reading && insert_register && *chord == KeyChord::ctrl('w') => {
                Some(Resolved::Command {
                    command: CHAR_ARGUMENT.to_owned(),
                    layer: EVIL_READ_CHAR_LAYER.to_owned(),
                    operator: None,
                })
            }
            [chord]
                if reading
                    && (chord.text().is_some()
                        || (self.evil.line.is_some()
                            && chord.mods.is_empty()
                            && matches!(
                                chord.key,
                                Key::Named(NamedKey::Return | NamedKey::Backspace)
                            ))) =>
            {
                Some(Resolved::Command {
                    command: CHAR_ARGUMENT.to_owned(),
                    layer: EVIL_READ_CHAR_LAYER.to_owned(),
                    operator: None,
                })
            }
            _ => None,
        }
    }

    /// Whether running `command` from `layer` now would leave an operator pending.
    pub(crate) fn evil_starts_operator(&self, command: &str, layer: &str) -> bool {
        self.evil.enabled
            && self.evil.state == EvilState::Normal
            && self.evil.op.is_none()
            && layer == EVIL_NORMAL_LAYER
            && Operator::from_command(command).is_some()
    }

    /// Resolve `keys` as an operator key, an optional count, and then whatever the layers that
    /// are on while an operator is pending bind. This is what typing the keys would run.
    pub(crate) fn evil_resolve_after_operator(
        &self,
        buffer: BufferId,
        keys: &[KeyChord],
    ) -> Option<Resolved> {
        if !self.evil.enabled || self.evil.state != EvilState::Normal || self.evil.op.is_some() {
            return None;
        }
        for split in 1..keys.len() {
            let operator = match self.lookup(buffer, &keys[..split]) {
                Lookup::Command { command, layer, .. }
                    if self.evil_starts_operator(command, layer) =>
                {
                    Operator::from_command(command)?
                }
                Lookup::Prefix => continue,
                _ => return None,
            };
            let (_, rest) = split_count(&keys[split..]);
            if rest.is_empty() {
                return Some(Resolved::Prefix);
            }
            let found = self
                .keymaps
                .lookup_with(buffer, rest, |layer, active| match layer {
                    EVIL_OPERATOR_LAYER => true,
                    EVIL_NORMAL_LAYER | EVIL_LEADER_LAYER | leader::EVIL_LEADER_KEY_LAYER => false,
                    crate::minibuffer::MINIBUFFER_NORMAL_LAYER => false,
                    _ => active,
                });
            return Some(match found {
                Lookup::Command { command, layer, .. } => Resolved::Command {
                    command: command.to_string(),
                    layer: layer.to_owned(),
                    operator: Some(operator.command()),
                },
                Lookup::Prefix => Resolved::Prefix,
                Lookup::Unbound => Resolved::Unbound,
            });
        }
        None
    }

    // ----- hooks called by key dispatch ----------------------------------------------------

    /// Whether the keys typed now are recorded for `.`: not those `.` types again.
    fn evil_records(&self) -> bool {
        !self.evil.repeat.in_dot && !self.kmacro_playing_dot()
    }

    pub(crate) fn evil_before_key(&mut self, chord: KeyChord) {
        // ESC abandons an unfinished key sequence and is then looked up on its own.
        if is_escape(chord) && !self.pending.is_empty() {
            self.pending.clear();
        }
        if self.evil.state == EvilState::Insert && self.evil.insert_start.is_none() {
            self.evil.insert_start = Some((self.current, self.point()));
        }
        self.evil_block_insert_before_key();
        if self.evil_records() {
            if self.evil.unit.is_empty() {
                self.evil.unit_log = self.log.len();
                self.evil.unit_shown = 0;
                self.evil_repeat_unit_begins();
                // Keys that start in insert state continue an insert begun before the buffer
                // was left, and keys that start in a prompt answer one the unit did not open:
                // the change is not all here, so `.` cannot repeat it.
                self.evil.tainted =
                    self.evil.state == EvilState::Insert || self.minibuffer().is_some();
            }
            self.evil.unit.push(chord);
            self.evil_repeat_before_key(chord);
            // A prompt the unit opened is typed into again by `.`, unless it is a password's,
            // a question only the owner answers, or one that opened by itself (R134).
            if self
                .minibuffer()
                .is_some_and(|m| m.is_secret() || m.owner_only() || m.guards_typed_ahead())
            {
                self.evil.tainted = true;
            }
            // A key another principal typed (remote control's `keys`, a package's) never
            // becomes the owner's last change: `.` would type it again as the owner
            // (spec/input/evil.md#R105).
            if !self.allowed_now(crate::principal::RequestKind::KeepAsOwners) {
                self.evil.tainted = true;
            }
        }
        self.evil_fix_cursor();
    }

    pub(crate) fn evil_after_key(&mut self, chord: KeyChord, outcome: &KeyOutcome) {
        // Recorded whoever types it (`.`, a keyboard macro, the system's text): a block
        // insert types it again on its other lines.
        self.evil_block_insert_after_key(chord, outcome);
        let records = self.evil_records();
        match outcome {
            KeyOutcome::Pending => {
                if records {
                    self.evil_repeat_after_key();
                }
                return;
            }
            KeyOutcome::Ran { command } => {
                let insert = self.evil.state == EvilState::Insert;
                // What is typed in insert state is `.` once it is left.
                if insert {
                    match command.as_str() {
                        "self-insert-command" => self.evil_note_inserted(chord.text(), false),
                        "newline" => {
                            self.evil_note_inserted(Some('\n'), false);
                            if let Some(replaced) = self.evil.replace.as_mut() {
                                replaced.push(None);
                            }
                        }
                        "delete-backward-char" => self.evil_note_inserted(None, true),
                        _ => {}
                    }
                }
                if records && self.evil_repeat_ran(command, insert) {
                    self.evil.tainted = true;
                }
                // The ex line is not a change `.` repeats (Vim's `@:` runs it again).
                if command == "evil-ex" {
                    self.evil.tainted = true;
                }
            }
            KeyOutcome::Remote(invocation) => {
                if records && self.evil_repeat_ran_lisp(&invocation.command) {
                    self.evil.tainted = true;
                }
                self.evil_cancel_pending();
            }
            KeyOutcome::Unbound(_) | KeyOutcome::Failed { .. } => self.evil_cancel_pending(),
        }
        if !records {
            return;
        }
        self.evil_repeat_after_key();
        let idle = self.pending.is_empty()
            && !self.describing
            && self.evil.op.is_none()
            && self.evil.read.is_none()
            && self.prefix_arg().is_none()
            && self.evil.state != EvilState::Insert;
        if !idle {
            return;
        }
        // A unit goes on through visual state, to the command that acts on the selection.
        if self.evil.state.is_visual() {
            self.evil.unit_shown = self.evil.unit.len();
            return;
        }
        self.evil_end_unit_here();
    }

    /// Set the unit being typed aside, for keys a command types there and then (`:normal`).
    pub(crate) fn evil_take_unit(&mut self) -> SavedUnit {
        SavedUnit {
            keys: std::mem::take(&mut self.evil.unit),
            log: self.evil.unit_log,
            shown: self.evil.unit_shown,
            tainted: self.evil.tainted,
            repeat: std::mem::take(&mut self.evil.repeat.unit),
        }
    }

    /// Take the unit set aside back.
    pub(crate) fn evil_restore_unit(&mut self, saved: SavedUnit) {
        self.evil.unit = saved.keys;
        self.evil.unit_log = saved.log;
        self.evil.unit_shown = saved.shown;
        self.evil.tainted = saved.tainted;
        self.evil.repeat.unit = saved.repeat;
    }

    /// The keys typed since the editor was idle end here, back in normal state: they are the
    /// last change if they changed something and may be repeated.
    pub(crate) fn evil_end_unit_here(&mut self) {
        if self.evil.unit.is_empty() || !self.evil_records() {
            return;
        }
        // A prompt's input is not the change: what its answer did is.
        let prompt = self.minibuffer_buffer();
        let edited = self.log.get(self.evil.unit_log..).is_some_and(|new| {
            new.iter().any(|txn| {
                txn.kind == TxnKind::Edit
                    && txn.invoke.is_none()
                    && txn.source != edom_protocol::TxnSource::Disk
                    && Some(txn.buffer) != prompt
            })
        });
        if !self.evil.tainted && self.evil.state == EvilState::Normal {
            self.evil_repeat_unit_ends(edited);
        }
        self.evil.unit.clear();
    }

    /// Runs after every outermost native command.
    pub(crate) fn evil_after_command(&mut self) {
        if !self.evil.enabled {
            return;
        }
        // An operator stays pending only across the commands that say so and across the keys
        // of a count.
        if self.evil.op.is_some() && !self.evil.keep_op && !self.keep.prefix {
            self.evil.op = None;
            self.evil_sync_layers();
        }
        self.evil.keep_op = false;
        // A register named with `"` is for the next command: it goes once a command ran
        // that neither used it nor waits on (an operator, a count, a character).
        if self.evil.registers.pending.is_some()
            && !self.evil.registers.keep
            && self.evil.op.is_none()
            && self.evil.read.is_none()
            && !self.keep.prefix
        {
            self.evil.registers.pending = None;
        }
        self.evil.registers.keep = false;
        self.evil_fix_cursor();
        // What a block insert typed goes to its other lines before anything else runs.
        self.evil_run_block_replay();
        if let Some(count) = self.evil.replay.take() {
            self.evil_replay(count);
        }
        if !self.evil.ex.pending_normal.is_empty() {
            self.evil_run_pending_normal();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::buffer::{Buffer, Recorder};

    /// A buffer holding `text`.
    pub(crate) fn buffer(text: &str) -> Buffer {
        let mut buf = Buffer::new(1);
        let mut rec = Recorder::new(&mut buf);
        rec.insert(0, text).unwrap();
        buf
    }

    #[test]
    fn counts_split_off_the_front() {
        let keys = |text: &str| -> Vec<KeyChord> { text.chars().map(KeyChord::char).collect() };
        assert_eq!(split_count(&keys("12dd")), (Some(12), &keys("dd")[..]));
        assert_eq!(split_count(&keys("dd")), (None, &keys("dd")[..]));
        assert_eq!(split_count(&keys("0x")), (None, &keys("0x")[..]));
        assert_eq!(split_count(&keys("10x")), (Some(10), &keys("x")[..]));
        assert_eq!(split_count(&keys("d2w")), (None, &keys("d2w")[..]));
    }

    /// A count typed in normal state before a key bound to a Lisp command (`3 C-c u`) is that
    /// command's prefix argument, and it is used up by the command.
    #[test]
    fn a_count_before_a_lisp_bound_key_is_its_prefix_argument() {
        use crate::{CommandSpec, Effect, Handler, KeySeq, SourceLoc, GLOBAL_LAYER};

        let mut ed = Editor::new();
        ed.set_evil(true);
        ed.define_command_with(
            CommandSpec {
                name: "upcase-word".to_owned(),
                effect: Effect::Reversible,
                doc: "A Lisp command.".to_owned(),
                source: SourceLoc {
                    file: "lisp/examples/commands.rkt".to_owned(),
                    line: 4,
                },
            },
            Handler::Remote,
        );
        ed.bind_key_str(GLOBAL_LAYER, "C-c u", "upcase-word")
            .unwrap();
        let mut feed = |keys: &str| {
            let seq: KeySeq = keys.parse().unwrap();
            let mut last = None;
            for chord in seq.chords() {
                last = Some(ed.handle_key(*chord));
            }
            match last {
                Some(KeyOutcome::Remote(invocation)) => invocation.prefix_arg,
                other => panic!("{keys}: {other:?}"),
            }
        };
        assert_eq!(feed("3 C-c u"), Some(3));
        // The count was consumed, and 0 is a digit inside a count.
        assert_eq!(feed("C-c u"), None);
        assert_eq!(feed("1 0 C-c u"), Some(10));
        // Visual state takes counts the same way.
        assert_eq!(feed("v 2 C-c u"), Some(2));
        assert_eq!(feed("C-c u"), None);
    }

    fn press(ed: &mut Editor, keys: &str) {
        let seq: crate::KeySeq = keys.parse().unwrap();
        for chord in seq.chords() {
            ed.handle_key(*chord);
        }
    }

    /// Only buffers that are not current and not in normal state have an entry, and a
    /// removed buffer leaves none.
    #[test]
    fn removed_buffers_leave_no_state_behind() {
        let mut ed = Editor::new();
        ed.set_evil(true);
        let a = ed.current_buffer();
        let b = ed.create_buffer("b");
        let c = ed.create_buffer("c");
        press(&mut ed, "i");
        ed.switch_to_buffer(b).unwrap();
        assert_eq!(ed.evil_parked_len(), 1);
        press(&mut ed, "v");
        ed.switch_to_buffer(c).unwrap();
        assert_eq!(ed.evil_parked_len(), 2);
        // Coming back takes the entry out again; leaving in normal state makes none.
        ed.switch_to_buffer(b).unwrap();
        assert_eq!(ed.evil_parked_len(), 1);
        press(&mut ed, "ESC");
        ed.switch_to_buffer(c).unwrap();
        assert_eq!(ed.evil_parked_len(), 1);

        // A buffer that is not current is removed.
        ed.remove_buffer(a).unwrap();
        assert_eq!(ed.evil_parked_len(), 0);

        // The current buffer is removed while it is in insert state: nothing is kept for
        // it, the undo group it held is let go, and the buffer arrived in has its own state.
        press(&mut ed, "i");
        assert!(ed.held_group.is_some());
        ed.remove_buffer(c).unwrap();
        assert_eq!(ed.current_buffer(), b);
        assert_eq!(ed.evil_state(), Some(EvilState::Normal));
        assert_eq!(ed.evil_parked_len(), 0);
        assert_eq!(ed.held_group, None);

        // Removed while a prompt is open over it.
        press(&mut ed, "v");
        press(&mut ed, "M-x");
        assert_eq!(ed.evil_parked_len(), 1);
        ed.remove_buffer(b).unwrap();
        assert_eq!(ed.evil_parked_len(), 0);
        press(&mut ed, "C-g");
        assert_eq!(ed.evil_state(), Some(EvilState::Normal));
        // The minibuffer's own state is not kept between prompts either.
        assert_eq!(ed.evil_parked_len(), 0);
    }

    /// A restored session starts every buffer in normal state and keeps nothing of the
    /// buffers it replaced.
    #[test]
    fn restoring_a_session_starts_in_normal_state() {
        let mut ed = Editor::new();
        ed.set_evil(true);
        let other = ed.create_buffer("other");
        press(&mut ed, "v");
        ed.switch_to_buffer(other).unwrap();
        press(&mut ed, "i");
        let session = ed.session();
        ed.restore_session(&session);
        assert_eq!(ed.evil_state(), Some(EvilState::Normal));
        assert_eq!(ed.evil_parked_len(), 0);
        assert_eq!(ed.held_group, None);
        assert!(ed.keymaps.is_active(EVIL_NORMAL_LAYER, ed.current_buffer()));
        assert!(!ed.keymaps.is_active(EVIL_INSERT_LAYER, ed.current_buffer()));
    }

    /// Turning evil on again puts every buffer in normal state.
    #[test]
    fn turning_evil_on_resets_every_buffer() {
        let mut ed = Editor::new();
        ed.set_evil(true);
        let a = ed.current_buffer();
        let b = ed.create_buffer("b");
        press(&mut ed, "i");
        ed.switch_to_buffer(b).unwrap();
        assert_eq!(ed.evil_state_of(a), Some(EvilState::Insert));
        ed.set_evil(false);
        assert_eq!(ed.evil_state_of(a), None);
        ed.set_evil(true);
        assert_eq!(ed.evil_state_of(a), Some(EvilState::Normal));
        assert_eq!(ed.evil_parked_len(), 0);
    }
}
