#!/usr/bin/env python3
"""Film edom's demo: each shot in demo/shots/ is a script the app runs invisibly, filming
itself (the `film` step, spec/shell/film.md), and the shots are joined into an MP4 and a
GIF (decision 0204). `just demo` builds the app and runs this.

    python3 scripts/demo.py --binary target/release/edom \\
        --watch target/release/examples/invisible [--shots 1,3] [--out DIR] ...

With `--app edom.app` in place of `--binary` it films an application bundle that is built
already, with the bundle's own Lisp, and builds nothing.

Nothing of the owner's is shown or touched (spec/shell/film.md#R10): each shot runs with
HOME set to a new demo home holding the demo's own configuration (demo/config/demo.rkt), a
clone of edom's public history as the project, and a `--script` run's isolation: no
session, history, trust file, grants, packages, cookie jar, Keychain key or instance lock.
`--config DIR` also copies three files of a configuration (keys.rkt, ui.rkt, commands.rkt;
never private.rkt, web.rkt or packages.rkt). Each shot is watched to stay invisible (R11).

Needs ffmpeg: on PATH, or else `nix run nixpkgs#ffmpeg --` is used. Standard library only.
"""

import argparse
import math
import os
import random
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# The files of the owner's configuration a demo may copy (R10): his keys, how edom looks,
# his small commands. Everything else (private.rkt, web.rkt's search engine, packages.rkt,
# which turns on remote control and the notes) stays where it is.
CONFIG_FILES = ("ui.rkt", "commands.rkt", "keys.rkt")

# The variables a shot inherits; every other one is left out.
KEPT_ENV = ("PATH", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR", "USER", "LOGNAME", "SHELL")

PUBLIC_URL = "https://github.com/edom-editor/edom"

# Where in the demo home the app's compiled Lisp is copied, as the bundle carries its own
# (scripts/bundle-lib.sh): help shows a Lisp command's source as ~/.local/share/edom/...,
# not as a path of the owner's checkout.
LISP_HOME = os.path.join(".local", "share", "edom")

# The window, in points; frames are this times the screen's scale.
WIDTH, HEIGHT = 1280, 800


def say(text):
    print(f"demo: {text}", flush=True)


def copy_config(config, edom_dir, demo_config):
    """Copy the owner's CONFIG_FILES that `config` has into `edom_dir` (the demo home's
    .edom/), then demo.rkt, and write an init.rkt requiring them. Returns the names copied
    from `config`."""
    os.makedirs(edom_dir, exist_ok=True)
    copied = []
    if config and os.path.isdir(config):
        for name in CONFIG_FILES:
            source = os.path.join(config, name)
            if os.path.isfile(source):
                shutil.copyfile(source, os.path.join(edom_dir, name))
                copied.append(name)
    shutil.copyfile(os.path.join(demo_config, "demo.rkt"), os.path.join(edom_dir, "demo.rkt"))
    requires = " ".join(f'"{name}"' for name in copied + ["demo.rkt"])
    with open(os.path.join(edom_dir, "init.rkt"), "w") as out:
        out.write(
            "#lang control\n"
            ";;; The demo's init file (scripts/demo.py).\n"
            f"(require {requires})\n"
        )
    return copied


def directives(path):
    """A shot's `#! WORD: VALUE` lines: what it needs beyond the common home. `path` (a
    directory put first on the shot's PATH), `flags` (more arguments), `init` (a form added
    to the demo's init file), `clone` (URL and name: a repository cloned into the home),
    `setup` (a script of demo/setup/ run in the home before the app starts), `needs` (a
    program that must be on PATH)."""
    found = {"path": [], "flags": [], "init": [], "clone": [], "setup": [], "needs": []}
    with open(path) as text:
        for line in text:
            if line.startswith("#!") and ":" in line:
                word, _, value = line[2:].partition(":")
                if word.strip() in found:
                    found[word.strip()].append(value.strip())
    return found


def new_directory(parent, owner=os.path.expanduser("~")):
    """A new directory below `parent`, by its real path (/tmp is /private/tmp): edom shortens
    the paths below HOME to ~ only when they are spelt as HOME is. Its path is as long as
    the owner's home directory, when that leaves room for a name, so that it can take that
    one's place in a program (`hide_home`)."""
    parent = os.path.realpath(parent)
    room = len(os.fsencode(owner)) - len(os.fsencode(parent)) - 1
    size = room if room >= 4 else 8
    name = ("edom" + "demo" * size)[:size]
    for _ in range(100):
        home = os.path.join(parent, name)
        try:
            os.mkdir(home, 0o700)
            return home
        except FileExistsError:
            # Another demo's: some other name of that length.
            name = "".join(random.choice("abcdefghijklmnopqrstuvwxyz") for _ in range(size))
    raise SystemExit(f"demo: no new directory could be made in {parent}")


def stop_daemons(home):
    """Stop what a shot left running: programs whose arguments name a file below its demo
    home (the daemon helia starts), which would write into the home after it is removed."""
    pattern = re.escape(home) + "/"
    for signal in ("-TERM", "-KILL"):
        # 1: none was found. helia's daemon does not stop for the first.
        if subprocess.run(["/usr/bin/pkill", signal, "-f", pattern], check=False).returncode:
            return
        time.sleep(1)


def hide_home(source, dest, home, owner=os.path.expanduser("~")):
    """Copy the program `source` to `dest` with `home` in place of the owner's home
    directory. A release build names the source files of its commands by their paths on the
    machine that built it, and help shows them; they become the demo home's.
    The two paths must be as long as each other, as nothing in the program may move."""
    old, new = os.fsencode(owner), os.fsencode(home)
    with open(source, "rb") as program:
        content = program.read()
    if old + b"/" in content:
        if len(old) != len(new):
            raise SystemExit(f"demo: {source} names {owner}, and {home} is not as long")
        content = content.replace(old + b"/", new + b"/")
    with open(dest, "wb") as out:
        out.write(content)
    shutil.copymode(source, dest)


def make_home(parent, config, source, extra=None, lisp=ROOT):
    """A new demo home in a new directory below `parent`: the configuration, a shell prompt,
    git's identity and the project, a clone of edom's public history. Returns (home,
    project). Help and prompts show its paths, so it is not below the work directory, whose
    path may name the owner (a home folder, a user's temporary folder)."""
    home = new_directory(parent)
    copy_config(config, os.path.join(home, ".edom"), os.path.join(ROOT, "demo", "config"))
    with open(os.path.join(home, ".zshrc"), "w") as out:
        # No user or host name in the prompt; no history kept.
        out.write("PROMPT='%F{blue}%~%f %# '\nRPROMPT=''\nunset HISTFILE\n")
    with open(os.path.join(home, ".gitconfig"), "w") as out:
        out.write("[user]\n\tname = edom demo\n\temail = demo@example.org\n"
                  "[init]\n\tdefaultBranch = main\n")
    project = os.path.join(home, "edom")
    env = shot_env(home, os.environ)
    subprocess.run(["git", "clone", "-q", "--single-branch", *clone_source(source), project],
                   check=True, env=env)
    git = ["git", "-C", project]
    # The published repository as its remote, with no branch of the clone's source left.
    subprocess.run([*git, "remote", "remove", "origin"], check=True, env=env)
    subprocess.run([*git, "remote", "add", "origin", PUBLIC_URL], check=True, env=env)
    subprocess.run([*git, "branch", "-q", "-m", "main"], check=True, env=env)
    copy_lisp(lisp, os.path.join(home, LISP_HOME))
    extra = extra or {"init": [], "clone": [], "setup": []}
    for clone in extra["clone"]:
        url, name = clone.split()
        subprocess.run(["git", "clone", "-q", "--depth", "1", url, os.path.join(home, name)],
                       check=True, env=shot_env(home, os.environ))
    if extra["init"]:
        with open(os.path.join(home, ".edom", "init.rkt"), "a") as out:
            out.write("".join(form + "\n" for form in extra["init"]))
    # The demo's own files (an Agda module, a paper), copied into the home.
    shutil.copytree(os.path.join(ROOT, "demo", "home"), home, dirs_exist_ok=True)
    for script in extra["setup"]:
        subprocess.run(["/bin/bash", os.path.join(ROOT, "demo", "setup", script)],
                       check=True, cwd=home, env=env)
    # A change for the git shot to stage.
    with open(os.path.join(project, "CONTRIBUTING.md"), "a") as out:
        out.write("\nThe demo's change: films of edom are made with `just demo`.\n")
    return home, project


def clone_source(source):
    """What `git clone` is given: a local repository's `public` branch (edom's public
    history), or the repository or URL as it is."""
    if os.path.isdir(source) and has_branch(source, "public"):
        return ["--branch", "public", source]
    if os.path.isdir(source):
        return [PUBLIC_URL]
    return [source]


def unpack_app(app):
    """The programs of an application bundle and its Resources, which have the Lisp."""
    programs = os.path.join(app, "Contents", "MacOS")
    if not os.path.isfile(os.path.join(programs, "edom-shell")):
        raise SystemExit(f"demo: {app} is not an edom.app")
    return programs, os.path.join(app, "Contents", "Resources")


def copy_programs(programs, dest, home):
    """Copy a bundle's programs to `dest`, outside any bundle: the copy is not the app macOS
    knows by the bundle's name, and replacing the bundle does not disturb a film. Returns
    the app's binary."""
    shutil.rmtree(dest, ignore_errors=True)
    os.makedirs(dest)
    for name in sorted(os.listdir(programs)):
        hide_home(os.path.join(programs, name), os.path.join(dest, name), home)
        # The bundle's signature covers its Info.plist and the programs as they were, so
        # macOS would kill them: they are signed again, for this machine alone.
        subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-",
                        os.path.join(dest, name)], check=True, capture_output=True)
    return os.path.join(dest, "edom-shell")


def copy_lisp(root, dest):
    """Copy the compiled Lisp below `root`, a checkout or a bundle's Resources (tests and tools left out) and the fetched Elisp
    libraries to `dest`, as scripts/bundle-lib.sh's copy_lisp does for the bundle."""
    if not os.path.exists(os.path.join(root, "lisp", "runtime", "compiled", "main_rkt.zo")):
        raise SystemExit("demo: compile the Lisp first: just build-lisp")
    os.makedirs(dest, exist_ok=True)
    subprocess.run(["/usr/bin/rsync", "-a", "--exclude", "tests", "--exclude", "tools",
                    os.path.join(root, "lisp"), dest + "/"], check=True)
    if os.path.isdir(os.path.join(root, "third_party")):
        subprocess.run(["/usr/bin/rsync", "-a", "--include", "*/", "--include", "*.el",
                        "--exclude", "*", os.path.join(root, "third_party"), dest + "/"],
                       check=True)
    # A bundle's files are read-only, and the demo home is removed after its shot.
    subprocess.run(["/bin/chmod", "-R", "u+w", dest], check=True)


def has_branch(repo, name):
    return subprocess.run(["git", "-C", repo, "rev-parse", "-q", "--verify", f"refs/heads/{name}"],
                          capture_output=True).returncode == 0


def shot_env(home, environ):
    """The environment of a shot: the kept variables, HOME the demo home, edom's Lisp from
    this checkout's copy in the demo home."""
    env = {name: environ[name] for name in KEPT_ENV if name in environ}
    env["HOME"] = home
    env["EDOM_ROOT"] = os.path.join(home, LISP_HOME)
    env.setdefault("SHELL", "/bin/zsh")
    env["TERM"] = "xterm-256color"
    return env


def shot_command(watch, binary, script, home, work):
    """The command line of a shot (R10, R11)."""
    return [
        watch, binary,
        "--script", script, "--script-answers",
        "--no-activate", "--web-ephemeral",
        # macOS's title bar, which a film does not show, rather than the window buttons over
        # the top-left window and the empty strip edom keeps for them.
        "--titlebar",
        "--init-home", home,
        "--init-cache", os.path.join(work, "init-cache"),
    ]


def serve_pages(directory):
    """Serve demo/pages/ on 127.0.0.1 for the shots (a form that sends nothing), as the
    web tests serve their fixtures: the system's web view shows http pages, edom's own
    renderer file: ones. Returns the base URL."""
    import functools
    import http.server
    import threading

    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *args):
            pass

    handler = functools.partial(Quiet, directory=directory)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return f"http://127.0.0.1:{server.server_address[1]}"


def fill(text, values):
    for key, value in values.items():
        text = text.replace("{" + key + "}", value)
    return text


def shots(names, directory=os.path.join(ROOT, "demo", "shots")):
    """The shots' scripts, TOPIC-N-what.script, in order: all, or those whose name is one
    of `names` (comma-separated) or starts with one followed by `-` (a topic: `terminals`,
    or `terminals-2`)."""
    found = sorted(n for n in os.listdir(directory) if n.endswith(".script"))
    if names:
        wanted = [w.strip() for w in names.split(",") if w.strip()]
        found = [n for n in found
                 if any(n.removesuffix(".script") == w or n.startswith(w + "-") for w in wanted)]
        if not found:
            raise SystemExit(f"demo: no shot is named {names}")
    return [os.path.join(directory, n) for n in found]


def description(path):
    """What a shot shows: its script's first comment line."""
    with open(path) as text:
        for line in text:
            if line.startswith("#"):
                return line.lstrip("#").strip()
    return ""


def length(manifest):
    return sum(seconds for _, seconds in read_manifest(manifest))


def run_shot(path, args, home, project, work):
    name = os.path.basename(path).removesuffix(".script")
    frames = os.path.join(work, "frames", name)
    if os.path.exists(frames):
        shutil.rmtree(frames)
    values = {"frames": frames, "project": project, "home": home, "page": args.page,
              "pages": args.pages_url,
              "width": str(WIDTH), "height": str(HEIGHT), "fps": str(args.fps)}
    with open(path) as source:
        script = fill(source.read(), values)
    script_path = os.path.join(work, "scripts", name + ".script")
    os.makedirs(os.path.dirname(script_path), exist_ok=True)
    with open(script_path, "w") as out:
        out.write(script)
    log = os.path.join(work, "logs", name + ".log")
    os.makedirs(os.path.dirname(log), exist_ok=True)
    say(f"shot {name}")
    started = time.monotonic()
    # Each line the run says, with when it was said: the keys' times for the keycast.
    lines = []
    extra = directives(path)
    env = shot_env(home, os.environ)
    if extra["path"]:
        env["PATH"] = os.pathsep.join(extra["path"] + [env.get("PATH", "")])
    flags = [fill(flag, values) for line in extra["flags"] for flag in line.split()]
    with open(log, "w") as out:
        child = subprocess.Popen(
            shot_command(args.watch, args.binary, script_path, home, work) + flags,
            cwd=project, env=env, stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True, bufsize=1,
        )
        for line in child.stdout:
            lines.append((time.monotonic(), line.rstrip("\n")))
            out.write(line)
        status = child.wait()
    manifest = os.path.join(frames, "frames.ffconcat")
    if status != 0 or not os.path.exists(manifest):
        with open(log) as text:
            tail = text.read()[-3000:]
        raise SystemExit(f"demo: shot {name} failed (status {status}); {log}:\n{tail}")
    say(f"shot {name}: {time.monotonic() - started:.1f} s")
    return name, manifest, key_times(script, lines)


def ffmpeg_program():
    if shutil.which("ffmpeg"):
        return ["ffmpeg"]
    return ["nix", "run", "nixpkgs#ffmpeg", "--"]


def read_manifest(path):
    """The (file, seconds) pairs of a film's frames.ffconcat (spec/shell/film.md#R4)."""
    frames = []
    with open(path) as text:
        for line in text:
            line = line.strip()
            if line.startswith("file '"):
                frames.append([line[len("file '"):-1], None])
            elif line.startswith("duration ") and frames:
                frames[-1][1] = float(line.split()[1])
    return [(name, seconds) for name, seconds in frames if seconds is not None]


def constant_rate(frames, fps):
    """For each frame of a video at `fps`, the film's frame shown then: each file for as
    many video frames as its time on screen covers, rounded so the times add up."""
    out, elapsed = [], 0.0
    for name, seconds in frames:
        elapsed += seconds
        out.extend([name] * (round(elapsed * fps) - len(out)))
    return out


def sequence(manifest, directory, fps):
    """Link a numbered sequence of the film's frames at a constant rate into `directory`,
    for ffmpeg's image reader: ffmpeg's concat demuxer does not keep a still image's
    duration exactly. Returns the pattern."""
    if os.path.exists(directory):
        shutil.rmtree(directory)
    os.makedirs(directory)
    source = os.path.dirname(manifest)
    for index, name in enumerate(constant_rate(read_manifest(manifest), fps)):
        os.symlink(os.path.join(source, name), os.path.join(directory, f"{index:06d}.png"))
    return os.path.join(directory, "%06d.png")


def shot_video_args(pattern, output, fps, width, keys=None):
    """A shot's frames, a constant-rate sequence, to an H.264 video (R12), with the keys
    pressed drawn from the subtitle file `keys` (R13)."""
    overlay = ""
    if keys:
        overlay = f",subtitles={keys}:fontsdir=/System/Library/Fonts"
    return [
        "-hide_banner", "-loglevel", "error", "-y",
        "-framerate", str(fps), "-i", pattern,
        "-vf", f"scale={width}:-2:flags=lanczos{overlay},format=yuv420p",
        "-c:v", "libx264", "-preset", "slow", "-crf", "20", "-tune", "animation",
        "-movflags", "+faststart", output,
    ]


def gif_args(video, output, fps, width):
    """A GIF of the video with one palette made from all of it (R12)."""
    return [
        "-hide_banner", "-loglevel", "error", "-y", "-i", video,
        "-vf",
        f"fps={fps},scale={width}:-1:flags=lanczos,split[a][b];"
        "[a]palettegen=max_colors=128:stats_mode=diff[p];"
        "[b][p]paletteuse=dither=none:diff_mode=rectangle",
        "-loop", "0", output,
    ]


# ---- keys shown on the videos (keycast) -------------------------------------------------

# The runner's pauses for paced keys: xorshift from this seed (shell/src/runner.rs).
PAUSE_SEED = 0x2545F4914F6CDD1D
MASK = (1 << 64) - 1

# A key stays shown this long after the last one, and keys this far apart start afresh.
KEY_SHOWN = 1.6
KEY_GAP = 1.0
# The most characters the box shows; older ones are dropped at the left.
KEY_WIDTH = 30


def key_steps(script):
    """The `key` and `type` steps of a filled-in script, in order: (chords, typed, pace),
    chords as the script names them (`type` gives its characters), pace in seconds or
    None."""
    steps, pace = [], None
    for line in script.splitlines():
        line = line.strip()
        word, _, rest = line.partition(" ")
        if word == "pace":
            parts = rest.split()
            pace = None if parts == ["off"] else (int(parts[0]), int(parts[1]))
        elif word == "key":
            steps.append((rest.split(), False, pace))
        elif word == "type":
            steps.append((list(rest), True, pace))
    return steps


def pauses(count, pace, state):
    """The next `count` pauses (seconds) of the runner's sequence at `pace` (ms), and the
    sequence's new state."""
    out = []
    lo, hi = pace
    for _ in range(count):
        x = state
        x ^= (x << 13) & MASK
        x ^= x >> 7
        x ^= (x << 17) & MASK
        state = x
        span = hi - lo
        out.append((lo + (x % (span + 1) if span else 0)) / 1000)
    return out, state


def key_times(script, lines):
    """When each chord was fed, in seconds from the film's start: from the times the
    runner said `film ...` and `key ...` (the end of each key step), and for paced steps
    the runner's own pauses, counted back from the step's end. Returns [(t, chord,
    typed)]."""
    steps = key_steps(script)
    start = next((t for t, line in lines if line.startswith("script: film ")), None)
    ends = [t for t, line in lines if line.startswith("script: key ")]
    if start is None:
        return []
    events, state = [], PAUSE_SEED
    for (chords, typed, pace), end in zip(steps, ends):
        if pace is None or not chords:
            times = [end] * len(chords)
        else:
            waits, state = pauses(len(chords), pace, state)
            times, t = [], end
            for wait in reversed(waits):
                t -= wait
                times.append(t)
            times.reverse()
        for t, chord in zip(times, chords):
            if t >= start:
                events.append((t - start, chord, typed))
    return events


def key_text(chords):
    """What the box shows for these (chord, typed) in a row: typed text as itself, keys
    in key syntax with spaces between."""
    text, last_typed = "", None
    for chord, typed in chords:
        if typed:
            piece = chord
            sep = "" if last_typed else " "
        else:
            piece = chord
            sep = " "
        text = (text + sep + piece) if text else piece
        last_typed = typed
    text = text.strip()
    if len(text) > KEY_WIDTH:
        text = "…" + text[-(KEY_WIDTH - 1):]
    return text


def key_cues(events, end):
    """(from, to, text) cues: each key shown as it is sent, with the keys before it in the
    same run, until the next key or KEY_SHOWN after the last."""
    cues, run = [], []
    for index, (t, chord, typed) in enumerate(events):
        if run and t - run[-1][0] > KEY_GAP:
            run = []
        run.append((t, chord, typed))
        nxt = events[index + 1][0] if index + 1 < len(events) else None
        until = t + KEY_SHOWN
        if nxt is not None and nxt - t <= KEY_GAP:
            until = nxt
        elif nxt is not None:
            until = min(until, nxt)
        cues.append((t, min(until, end), key_text([(c, ty) for _, c, ty in run])))
    return [c for c in cues if c[1] > c[0]]


def ass_time(seconds):
    cs = int(round(seconds * 100))
    return f"{cs // 360000}:{cs // 6000 % 60:02d}:{cs // 100 % 60:02d}.{cs % 100:02d}"


def ass_escape(text):
    """Text as libass shows it: a backslash followed by a word joiner, so that `\\N` and the
    like stay text, and braces escaped."""
    return text.replace("\\", "\\\u2060").replace("{", "\\{").replace("}", "\\}")


def write_ass(path, cues, width, height):
    """The cues as an ASS subtitle file: in the bottom-right corner, over the end of the echo
    area, the one line of the window where a message seldom reaches and nothing else is."""
    size = round(height * 0.045)
    lines = [
        "[Script Info]", "ScriptType: v4.00+", f"PlayResX: {width}", f"PlayResY: {height}",
        "WrapStyle: 2", "",
        "[V4+ Styles]",
        "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, "
        "BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, "
        "BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding",
        f"Style: Keys,JetBrains Mono,{size},&H00C08CFF,&H00C08CFF,&H001F1416,&H001F1416,1,0,0,0,"
        f"100,100,0,0,3,{round(size * 0.08)},0,3,20,{round(width * 0.008)},"
        f"{round(height * 0.005)},1",
        "",
        "[Events]",
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text",
    ]
    for start, end, text in cues:
        lines.append(f"Dialogue: 0,{ass_time(start)},{ass_time(end)},Keys,,0,0,0,,"
                     f"{ass_escape(text)}")
    with open(path, "w") as out:
        out.write("\n".join(lines) + "\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    app = parser.add_mutually_exclusive_group(required=True)
    app.add_argument("--binary", help="the app's binary (a distribution's edom)")
    app.add_argument("--app", help="a built application bundle, filmed with its own Lisp")
    parser.add_argument("--watch", required=True, help="the invisible watch (webview example)")
    parser.add_argument("--config", default=None,
                        help="a configuration (~/.edom) of which keys.rkt, ui.rkt and "
                             "commands.rkt are copied too; the demo's own alone without it")
    parser.add_argument("--project-from", default=ROOT,
                        help="the repository to clone the project from (its `public` branch "
                             "when it has one; else the published edom)")
    parser.add_argument("--shots", default="",
                        help="only these shots or topics: terminals,git-1")
    parser.add_argument("--out", default=os.path.join(ROOT, "target", "demo"))
    parser.add_argument("--work", default=None, help="the frames and the demo home")
    parser.add_argument("--home-in", default="/tmp",
                        help="where the demo home is made (its path shows in help)")
    parser.add_argument("--page", default="doc.rust-lang.org/std/",
                        help="the page the browsing and help shots show (https is assumed)")
    parser.add_argument("--fps", type=int, default=30)
    parser.add_argument("--width", type=int, default=1920, help="the MP4's width")
    parser.add_argument("--gif-width", type=int, default=1280)
    parser.add_argument("--longest", type=float, default=40.0,
                        help="seconds a GIF may last; a longer shot is cut into pieces")
    parser.add_argument("--gif-limit", type=float, default=1.5,
                        help="MB a GIF may have; a larger one is made again smaller")
    parser.add_argument("--copy-to", default=None,
                        help="also copy the GIFs, the MP4s and index.md here")
    parser.add_argument("--gif-fps", type=int, default=10)
    parser.add_argument("--keep-frames", action="store_true")
    args = parser.parse_args(argv)
    args.watch = os.path.abspath(args.watch)
    work = os.path.abspath(args.work or os.path.join(args.out, "work"))
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    os.makedirs(work, exist_ok=True)
    lisp, programs = ROOT, None
    if args.app:
        programs, lisp = unpack_app(os.path.abspath(args.app))
        args.binary = os.path.join(programs, "edom-shell")
    args.binary = os.path.abspath(args.binary)
    for program in (args.binary, args.watch):
        if not os.access(program, os.X_OK):
            raise SystemExit(f"demo: {program} is not there; `just demo` builds it")
    ffmpeg = ffmpeg_program()
    args.pages_url = serve_pages(os.path.join(ROOT, "demo", "pages"))
    entries = []
    for path in shots(args.shots):
        # Each shot in a home of its own: what one shot did (a staged hunk, a commit) is
        # not the next one's start.
        extra = directives(path)
        for program in extra["needs"]:
            if not shutil.which(program):
                raise SystemExit(f"demo: {os.path.basename(path)} needs {program} on PATH")
        home, project = make_home(args.home_in, args.config, os.path.abspath(args.project_from),
                                  extra, lisp)
        try:
            if programs:
                args.binary = copy_programs(programs, os.path.join(work, "app"), home)
            name, manifest, keys = run_shot(path, args, home, project, work)
        finally:
            stop_daemons(home)
            shutil.rmtree(home, ignore_errors=True)
        for entry in make_videos(ffmpeg, name, manifest, keys, args, out, work):
            what = description(path)
            number, count = entry["part"]
            entry["what"] = what if count == 1 else f"{what} (part {number} of {count})"
            entries.append(entry)
        if not args.keep_frames:
            shutil.rmtree(os.path.dirname(manifest), ignore_errors=True)
    index = os.path.join(out, "index.md")
    write_index(index, entries)
    if args.copy_to:
        os.makedirs(args.copy_to, exist_ok=True)
        for entry in entries:
            for path in (entry["gif"], entry["mp4"]):
                shutil.copy2(path, args.copy_to)
        write_index(os.path.join(args.copy_to, "index.md"), entries)
    for entry in entries:
        say(f"{entry['gif']}: {entry['seconds']:.1f} s, "
            f"{os.path.getsize(entry['gif']) / 1e6:.1f} MB")
    return 0


# GIF settings tried in turn until one is under the limit: (frames a second, width).
GIF_STEPS = ((10, 1.0), (8, 1.0), (8, 0.85), (6, 0.75))


def parts(seconds, longest):
    """(start, length) of the pieces a shot of `seconds` is cut into, none longer than
    `longest`, all about as long."""
    count = max(1, math.ceil(seconds / longest - 1e-9))
    piece = seconds / count
    return [(index * piece, piece) for index in range(count)]


def make_videos(ffmpeg, name, manifest, keys, args, out, work):
    """A shot's MP4s and GIFs in `out`, cut into pieces of at most --longest seconds
    (R12), with the keys pressed on them (R13). Returns one entry a piece."""
    seconds = length(manifest)
    whole = os.path.join(work, "videos", name + ".mp4")
    os.makedirs(os.path.dirname(whole), exist_ok=True)
    ass = os.path.join(work, "videos", name + ".ass")
    height = round(args.width * HEIGHT / WIDTH / 2) * 2
    write_ass(ass, key_cues(keys, seconds), args.width, height)
    pattern = sequence(manifest, os.path.join(work, "sequence", name), args.fps)
    subprocess.run([*ffmpeg, *shot_video_args(pattern, whole, args.fps, args.width, ass)],
                   check=True)
    shutil.rmtree(os.path.dirname(pattern))
    pieces = parts(seconds, args.longest)
    entries = []
    for index, (start, piece) in enumerate(pieces):
        stem = name if len(pieces) == 1 else f"{name}-{index + 1}"
        mp4 = os.path.join(out, stem + ".mp4")
        gif = os.path.join(out, stem + ".gif")
        if len(pieces) == 1:
            shutil.copyfile(whole, mp4)
        else:
            subprocess.run([*ffmpeg, "-hide_banner", "-loglevel", "error", "-y",
                            "-ss", f"{start:.3f}", "-t", f"{piece:.3f}", "-i", whole,
                            "-c:v", "libx264", "-preset", "slow", "-crf", "20",
                            "-tune", "animation", "-pix_fmt", "yuv420p",
                            "-movflags", "+faststart", mp4], check=True)
        for fps, scale in GIF_STEPS:
            fps = min(fps, args.gif_fps)
            width = int(args.gif_width * scale) // 2 * 2
            subprocess.run([*ffmpeg, *gif_args(mp4, gif, fps, width)], check=True)
            if os.path.getsize(gif) <= args.gif_limit * 1e6:
                break
        entries.append({"name": stem, "gif": gif, "mp4": mp4, "seconds": piece,
                        "part": (index + 1, len(pieces))})
    os.remove(whole)
    return entries


def write_index(path, entries):
    """index.md: each GIF, what it shows and how long it is. The entries of GIFs made by
    an earlier run (`--shots` makes some) are kept; the list is in the names' order."""
    lines = {}
    if os.path.exists(path):
        with open(path) as text:
            for line in text:
                if line.startswith("- `") and "`" in line[3:]:
                    lines[line[3:line.index("`", 3)]] = line.rstrip("\n")
    for entry in entries:
        size = os.path.getsize(entry["gif"]) / 1e6
        lines[f"{entry['name']}.gif"] = (f"- `{entry['name']}.gif` ({entry['seconds']:.0f} s, "
                                         f"{size:.1f} MB): {entry['what']}")
    head = ["# edom's demo GIFs", "",
            "Made by `just demo` (scripts/demo.py, demo/shots/); each has an MP4 beside it.",
            ""]
    with open(path, "w") as out:
        out.write("\n".join(head + [lines[name] for name in sorted(lines)]) + "\n")


if __name__ == "__main__":
    sys.exit(main())
