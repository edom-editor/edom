//! Scripts that drive the window for end-to-end tests (`edom-shell --script FILE`).
//!
//! A script is a list of steps, one a line; `#` starts a comment. The window runs them in
//! order from its own event loop, so a step that waits lets everything else go on: pages
//! load, frames are drawn, the Lisp runtime answers. The first step that fails ends the
//! run with a non-zero exit status. Every step prints a line to standard output.
//!
//! ```text
//! key <chords>            feed chords to the editor, as `--bench-keys` does
//! press <chords>          feed chords as keys that went down and are still down: a key
//!                         that scrolls a page scrolls until `release`
//! release <chords>        those keys came up
//! hold <chord>            the chord's key went down as a typed key does: handled, then
//!                         repeated by edom while it is held if edom repeats it (EV-0017;
//!                         a run has edom's repeat only with `--key-repeat`)
//! lift <chord>            the held key came up, read as `chord`: `lift v` after `hold V`
//!                         is Shift let go first (no key code: compared as chords)
//! type <text>             feed the characters of the rest of the line as chords
//! insert <text>           the system inserts the rest of the line into the focused
//!                         window's view as the Character Viewer does: an
//!                         `insertText:replacementRange:` with no key press and no
//!                         marked text (spec/input/keymaps.md#R110)
//! click <x> <y> [page]    post a real click at that point of the page shown, in points
//!                         from its top-left corner (reliable only after `activate`:
//!                         AppKit treats a click on a window that is not key differently);
//!                         with `page`, of the page or PDF whose buffer's name contains it
//! command-click <x> <y> [page]  the same with Command held
//! wheel <dx> <dy> <n> <ms>  post a two-finger scroll on the trackpad over the page shown:
//!                         n events of (dx, dy) pixels, one every ms, with the phases of
//!                         a gesture. Positive dy scrolls the page up, as the trackpad's do
//! post <chords>           post real key presses to the window through AppKit: they pass
//!                         the key monitor and the first responder like typed keys
//! bind <layer> <key...> <command>  bind a key as an init file does (`~/.edom`, decision
//!                         0035): scripted runs load no init, so a script binds the
//!                         owner's keys it uses; the key may have spaces, the command is
//!                         the last word
//! command <name> [arg]    run a command by name, with the rest of the line as argument
//!                         (several arguments are separated by ` | `)
//! wait [ms] <condition>   wait until the condition holds (10000 ms unless given)
//! expect <condition>      the condition must hold now
//! sleep <ms>
//! snapshot <file.png>     write a picture of the page shown and wait for it
//! screenshot <file.png>   write a picture of the whole window, as the window server has
//!                         it (`screencapture`; needs the Screen Recording
//!                         permission, so no test uses it)
//! frame <file.bmp>        write what the engine itself draws of the focused frame
//!                         (everything but web views)
//! film <dir> [fps]        from now on write a frame of the focused frame to DIR fps times
//!                         a second (30 unless given) as the app shows it: the engine's
//!                         frame with each web view's picture pasted over its box, a PNG
//!                         file for each frame that differs from the one before, and at
//!                         the end `frames.ffconcat` with how long each was shown
//!                         (spec/shell/film.md; no screen capture: the window may be
//!                         invisible)
//! film stop               end the film and wait for its files (a run's end ends it too)
//! pace <min> <max>        from now on `key` and `type` feed one chord at a time, waiting
//!                         from min to max ms after each, as someone typing does
//! pace off                feed them all at once again (the default)
//! caption <text>          show the text in the echo area, as `message` does
//! size <width> <height>   make the focused frame's window this many points wide and high
//! dump <file>             write the mirror of the page shown as an outline
//! record <dir>            from now on write every message of a page's script to a file
//! eval <javascript>       evaluate in the page shown (in the injected script's world)
//! html <url> <file>       show the file in the page shown as the document at the URL,
//!                         which is not fetched (a page of a public site, served here)
//! print <what>            title | url | text | message | stats | history | describe <key>
//!                         | profile (the page's profile and its view's)
//!                         | settings (the WebKit settings of the page's view, P-05)
//!                         | protections (every protection WebKit reports of the view
//!                         and its store: R1, R25 of spec/web/browser-security.md)
//!                         | prompt (the open prompt's question)
//!                         | pdf (a PDF buffer's pages, cursor, selection, zoom)
//!                         | kill (the newest entry of the kill ring)
//!                         | blocker (the blocker's report) | windows (each window's buffer
//!                         and box in the last frame) | frames (the editor's frames,
//!                         their screen boxes, the focused one) | views (each web view's box, size
//!                         and whether it is shown) | bar (what the browser bar shows
//!                         of the page: security, progress, history, certificates, and
//!                         the view's progress reports)
//! latency <n> <ms> <chords>  feed n chords, one every ms, and print how long each waited
//!                         for the event loop and took to handle
//! activate                make the window the key window (takes the keyboard from
//!                         whoever is typing; `post` of Command chords and ESC needs it)
//! hide                    hide the application again
//! quit
//! ```
//!
//! Conditions: `title <text>`, `url <text>`, `text <text>`, `notext <text>` (the buffer's
//! name, the page's URL and the buffer's text contain it, or not), `message <text>` (the
//! echo area), `loaded`, `state normal|insert|emacs`, `focus web|host` (which view has the
//! system's keyboard focus: after ESC a page keeps it, WV-0062), `keys edom|page` (where a
//! key typed now goes, as the key monitor decides it), `nodes <n>` (the mirror has at least n nodes), `history <n>` and `index <n>`
//! (the page's history has n entries; entry n is shown, from 0), `buffers <n>`,
//! `workspaces <n>`, `views <n>` and `shown <n>` (how many web views there are, and how
//! many are not hidden), `hinting yes|no`, `hints <n>` (the page has labelled n elements),
//! `keywindow`, `blocker <text>` (the blocker's one-line status contains it: `compiled`,
//! `off`, `2 of 2 lists`), `blocking yes|no` (the view of the page shown has the blocker's
//! rule lists, and there are some), `placed` (every web view is where the editor's windows
//! say: the view of a page that a window of a workspace a frame shows is shown over the
//! box of that window (the selected one if it shows the page, else the first) in that
//! frame's last frame, which was drawn after the windows last changed; every other view is
//! hidden),
//! `security secure|mixed|not-secure|local|unknown` (the page's security indicator),
//! `prompt <text>` (a prompt is open and its question contains it), `pdf <n>` (the buffer
//! shown is a PDF of n pages, all of whose text has arrived), `kill <text>` (the newest
//! entry of edom's kill ring contains it; the system pasteboard is never looked at),
//! `frames <n>` (the editor has n frames, the shell an OS window for each of them, and a
//! frame was drawn for each window since it opened: built for its size and presented, or
//! not presented because the window is occluded, as an invisible run's always are;
//! WIN-0021).

use std::path::PathBuf;
use std::time::Duration;

use petra::{KeyChord, KeySeq};

/// What a `wait` or `expect` asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    Title(String),
    Url(String),
    Text(String),
    NoText(String),
    Message(String),
    Loaded,
    State(String),
    Focus(String),
    Keys(String),
    Nodes(usize),
    History(usize),
    Index(usize),
    Buffers(usize),
    Workspaces(usize),
    Views(usize),
    Shown(usize),
    Hinting(bool),
    /// An extension's popup is shown (`yes`) or not.
    Popup(bool),
    Hints(usize),
    KeyWindow,
    Blocker(String),
    Blocking(bool),
    Security(String),
    Placed,
    Prompt(String),
    /// The buffer shown is a PDF of this many pages, all of whose text has arrived.
    Pdf(usize),
    /// The newest entry of the kill ring contains the text.
    Kill(String),
    /// The editor has this many frames, each with an OS window a frame was drawn for.
    Frames(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Key(Vec<KeyChord>),
    Press(Vec<KeyChord>),
    Release(Vec<KeyChord>),
    /// A key went down as a typed one does: with edom's own repeat while it is held.
    Hold(KeyChord),
    /// The held key came up, read as `chord` (Shift may have been let go first).
    Lift(KeyChord),
    /// The system inserts this text into the focused window's view, with no key press.
    Insert(String),
    Post(Vec<KeyChord>),
    /// A click at (x, y) of the page shown, or of the page whose buffer's name contains
    /// the text.
    /// With Command held: `command-click`.
    Click(u32, u32, Option<String>, bool),
    /// A trackpad scroll: this many events of (dx, dy) pixels, one every interval.
    Wheel {
        dx: i32,
        dy: i32,
        count: usize,
        interval: Duration,
    },
    Command(String, Option<String>),
    /// Bind a key in a layer, as an init file does.
    Bind(String, String, String),
    Wait(Condition, Duration),
    Expect(Condition),
    Sleep(Duration),
    Snapshot(PathBuf),
    Screenshot(PathBuf),
    Frame(PathBuf),
    /// Start a film in the directory at this many frames a second.
    Film(PathBuf, u32),
    FilmStop,
    /// Feed chords one at a time, waiting from the first to the second after each; `None`:
    /// all at once.
    Pace(Option<(Duration, Duration)>),
    Caption(String),
    /// Resize the focused frame's window, in points.
    Size(u32, u32),
    Dump(PathBuf),
    Record(PathBuf),
    Eval(String),
    /// Show a file as the document at a URL, which is not fetched.
    Html(String, PathBuf),
    Print(String),
    Latency {
        count: usize,
        interval: Duration,
        chords: Vec<KeyChord>,
    },
    Activate,
    Hide,
    Quit,
}

/// How long a `wait` waits unless it says.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(10);

fn chords(text: &str) -> Result<Vec<KeyChord>, String> {
    let keys: KeySeq = text
        .trim()
        .parse()
        .map_err(|error| format!("{text:?}: {error}"))?;
    Ok(keys.chords().to_vec())
}

fn chord_one(text: &str) -> Result<KeyChord, String> {
    match chords(text)?[..] {
        [chord] => Ok(chord),
        _ => Err(format!("{text:?}: one chord")),
    }
}

fn number(text: &str) -> Result<u64, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text:?} is not a number"))
}

fn condition(text: &str) -> Result<Condition, String> {
    let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
    let rest = rest.trim();
    let needs = |what: &str| {
        if rest.is_empty() {
            Err(format!("`{word}` needs {what}"))
        } else {
            Ok(rest.to_owned())
        }
    };
    Ok(match word {
        "title" => Condition::Title(needs("a text")?),
        "url" => Condition::Url(needs("a text")?),
        "text" => Condition::Text(needs("a text")?),
        "notext" => Condition::NoText(needs("a text")?),
        "message" => Condition::Message(needs("a text")?),
        "loaded" => Condition::Loaded,
        "state" => Condition::State(needs("a state")?),
        "focus" => Condition::Focus(needs("web or host")?),
        "keys" => Condition::Keys(needs("edom or page")?),
        "nodes" => Condition::Nodes(number(rest)? as usize),
        "history" => Condition::History(number(rest)? as usize),
        "index" => Condition::Index(number(rest)? as usize),
        "buffers" => Condition::Buffers(number(rest)? as usize),
        "workspaces" => Condition::Workspaces(number(rest)? as usize),
        "views" => Condition::Views(number(rest)? as usize),
        "shown" => Condition::Shown(number(rest)? as usize),
        "hinting" => Condition::Hinting(rest == "yes"),
        "popup" => Condition::Popup(rest == "yes"),
        "hints" => Condition::Hints(number(rest)? as usize),
        "keywindow" => Condition::KeyWindow,
        "blocker" => Condition::Blocker(needs("a text")?),
        "blocking" => Condition::Blocking(rest == "yes"),
        "security" => Condition::Security(needs("secure, mixed, not-secure, local or unknown")?),
        "placed" => Condition::Placed,
        "prompt" => Condition::Prompt(needs("a text")?),
        "pdf" => Condition::Pdf(number(rest)? as usize),
        "kill" => Condition::Kill(needs("a text")?),
        "frames" => Condition::Frames(number(rest)? as usize),
        other => return Err(format!("no condition `{other}`")),
    })
}

/// Parse a script. Errors name the line.
pub fn parse(source: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (index, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let rest = rest.trim();
        let step = (|| -> Result<Step, String> {
            Ok(match word {
                "key" => Step::Key(chords(rest)?),
                "press" => Step::Press(chords(rest)?),
                "hold" => Step::Hold(chord_one(rest)?),
                "lift" => Step::Lift(chord_one(rest)?),
                "release" => Step::Release(chords(rest)?),
                "post" => Step::Post(chords(rest)?),
                "wheel" => {
                    let parts: Vec<&str> = rest.split_whitespace().collect();
                    let [dx, dy, count, ms] = parts[..] else {
                        return Err("wheel takes dx, dy, a count and milliseconds".to_owned());
                    };
                    let signed = |text: &str| {
                        text.parse::<i32>()
                            .map_err(|_| format!("{text:?} is not a number"))
                    };
                    Step::Wheel {
                        dx: signed(dx)?,
                        dy: signed(dy)?,
                        count: number(count)? as usize,
                        interval: Duration::from_millis(number(ms)?),
                    }
                }
                "click" | "command-click" => {
                    let (x, y) = rest.split_once(' ').unwrap_or((rest, ""));
                    let (y, page) = y.split_once(' ').unwrap_or((y, ""));
                    let page = Some(page.trim().to_owned()).filter(|page| !page.is_empty());
                    Step::Click(
                        number(x)? as u32,
                        number(y)? as u32,
                        page,
                        word == "command-click",
                    )
                }
                "type" => Step::Key(rest.chars().map(KeyChord::char).collect()),
                "insert" => Step::Insert(rest.to_owned()),
                "bind" => {
                    let words: Vec<&str> = rest.split_whitespace().collect();
                    if words.len() < 3 {
                        return Err("`bind` needs a layer, a key and a command".to_owned());
                    }
                    Step::Bind(
                        words[0].to_owned(),
                        words[1..words.len() - 1].join(" "),
                        words[words.len() - 1].to_owned(),
                    )
                }
                "command" => {
                    let (name, arg) = rest.split_once(' ').unwrap_or((rest, ""));
                    if name.is_empty() {
                        return Err("`command` needs a name".to_owned());
                    }
                    let arg = arg.trim();
                    Step::Command(name.to_owned(), (!arg.is_empty()).then(|| arg.to_owned()))
                }
                "wait" => {
                    let (first, after) = rest.split_once(' ').unwrap_or((rest, ""));
                    match first.parse::<u64>() {
                        Ok(ms) => Step::Wait(condition(after.trim())?, Duration::from_millis(ms)),
                        Err(_) => Step::Wait(condition(rest)?, DEFAULT_WAIT),
                    }
                }
                "expect" => Step::Expect(condition(rest)?),
                "sleep" => Step::Sleep(Duration::from_millis(number(rest)?)),
                "snapshot" => Step::Snapshot(PathBuf::from(rest)),
                "screenshot" => Step::Screenshot(PathBuf::from(rest)),
                "frame" => Step::Frame(PathBuf::from(rest)),
                "film" => match rest.split_whitespace().collect::<Vec<_>>()[..] {
                    ["stop"] => Step::FilmStop,
                    [dir] => Step::Film(PathBuf::from(dir), crate::film::DEFAULT_FPS),
                    [dir, fps] => {
                        let fps = number(fps)?;
                        if fps == 0 || fps > u64::from(crate::film::MAX_FPS) {
                            return Err(format!(
                                "film: {fps} frames a second is not 1 to {}",
                                crate::film::MAX_FPS
                            ));
                        }
                        Step::Film(PathBuf::from(dir), fps as u32)
                    }
                    _ => return Err("film <dir> [fps] or film stop".to_owned()),
                },
                "pace" => match rest.split_whitespace().collect::<Vec<_>>()[..] {
                    ["off"] => Step::Pace(None),
                    [min, max] => {
                        let (min, max) = (number(min)?, number(max)?);
                        if min > max || max > 10_000 {
                            return Err("pace: min <= max <= 10000 ms".to_owned());
                        }
                        Step::Pace(Some((
                            Duration::from_millis(min),
                            Duration::from_millis(max),
                        )))
                    }
                    _ => return Err("pace <min-ms> <max-ms> or pace off".to_owned()),
                },
                "caption" => Step::Caption(rest.to_owned()),
                "size" => match rest.split_whitespace().collect::<Vec<_>>()[..] {
                    [width, height] => {
                        let (width, height) = (number(width)?, number(height)?);
                        if !(200..=8192).contains(&width) || !(150..=8192).contains(&height) {
                            return Err(
                                "size: 200 to 8192 points wide, 150 to 8192 high".to_owned()
                            );
                        }
                        Step::Size(width as u32, height as u32)
                    }
                    _ => return Err("size <width> <height>".to_owned()),
                },
                "dump" => Step::Dump(PathBuf::from(rest)),
                "record" => Step::Record(PathBuf::from(rest)),
                "eval" => Step::Eval(rest.to_owned()),
                "html" => match rest.split_once(' ') {
                    Some((url, file)) => Step::Html(url.to_owned(), PathBuf::from(file.trim())),
                    None => return Err("html <url> <file>".to_owned()),
                },
                "print" => Step::Print(rest.to_owned()),
                "latency" => {
                    let mut parts = rest.splitn(3, ' ');
                    let count = number(parts.next().unwrap_or(""))? as usize;
                    let interval = Duration::from_millis(number(parts.next().unwrap_or(""))?);
                    let chords = chords(parts.next().unwrap_or(""))?;
                    Step::Latency {
                        count,
                        interval,
                        chords,
                    }
                }
                "activate" => Step::Activate,
                "hide" => Step::Hide,
                "quit" => Step::Quit,
                other => return Err(format!("no step `{other}`")),
            })
        })()
        .map_err(|error| format!("line {}: {error}", index + 1))?;
        steps.push(step);
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_parses() {
        let steps = parse(
            "# open a page\n\
             command browse-url http://127.0.0.1:8000/\n\
             wait 5000 title Fixture one\n\
             wait loaded\n\
             key j j G\n\
             type hello world\n\
             expect state normal\n\
             snapshot /tmp/x.png\n\
             latency 50 10 j k\n\
             quit\n",
        )
        .unwrap();
        assert_eq!(steps.len(), 9);
        assert_eq!(
            steps[0],
            Step::Command(
                "browse-url".to_owned(),
                Some("http://127.0.0.1:8000/".to_owned())
            )
        );
        assert_eq!(
            steps[1],
            Step::Wait(
                Condition::Title("Fixture one".to_owned()),
                Duration::from_secs(5)
            )
        );
        assert_eq!(steps[2], Step::Wait(Condition::Loaded, DEFAULT_WAIT));
        assert!(matches!(&steps[3], Step::Key(chords) if chords.len() == 3));
        assert!(matches!(&steps[4], Step::Key(chords) if chords.len() == 11));
        assert!(matches!(&steps[7], Step::Latency { count: 50, .. }));
    }

    // spec: shell/film#R1, shell/film#R7, shell/film#R8
    #[test]
    fn the_filming_steps_parse() {
        let steps = parse(
            "size 1280 800\n\
             film /tmp/f\n\
             film /tmp/g 24\n\
             pace 60 120\n\
             caption Editing with evil\n\
             pace off\n\
             film stop\n",
        )
        .unwrap();
        assert_eq!(
            steps,
            vec![
                Step::Size(1280, 800),
                Step::Film(PathBuf::from("/tmp/f"), crate::film::DEFAULT_FPS),
                Step::Film(PathBuf::from("/tmp/g"), 24),
                Step::Pace(Some((
                    Duration::from_millis(60),
                    Duration::from_millis(120)
                ))),
                Step::Caption("Editing with evil".to_owned()),
                Step::Pace(None),
                Step::FilmStop,
            ]
        );
        for bad in [
            "film",
            "film /tmp/f 0",
            "film /tmp/f 500",
            "film /tmp/f 30 extra",
            "pace 120 60",
            "pace fast",
            "size 10 10",
            "size 1280",
        ] {
            assert!(parse(bad).is_err(), "{bad} is refused");
        }
    }

    #[test]
    fn errors_name_the_line() {
        assert!(parse("key j\nfrobnicate\n")
            .unwrap_err()
            .starts_with("line 2"));
        assert!(parse("wait title\n").is_err());
        assert!(parse("key C-\n").is_err());
        assert!(parse("expect nodes many\n").is_err());
    }
}
