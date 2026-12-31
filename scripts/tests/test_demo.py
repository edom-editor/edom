"""Tests of scripts/demo.py: what a shot of the demo is given and what it is not
(spec/shell/film.md#R10, R11, R12).

Run with `python3 -m unittest discover -s scripts/tests` (`just test-scripts`).
"""

import importlib.util
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))

_loader = importlib.util.spec_from_file_location(
    "demo", os.path.join(os.path.dirname(HERE), "demo.py")
)
demo = importlib.util.module_from_spec(_loader)
_loader.loader.exec_module(demo)


class Demo(unittest.TestCase):
    def test_only_the_keys_looks_and_commands_are_copied(self):
        with tempfile.TemporaryDirectory() as tmp:
            config = os.path.join(tmp, "config")
            os.makedirs(config)
            for name in ("init.rkt", "keys.rkt", "ui.rkt", "commands.rkt", "private.rkt",
                         "web.rkt", "packages.rkt", "README.md"):
                with open(os.path.join(config, name), "w") as out:
                    out.write(f"#lang control\n;; {name}\n")
            edom = os.path.join(tmp, "home", ".edom")
            copied = demo.copy_config(config, edom, os.path.join(demo.ROOT, "demo", "config"))
            self.assertEqual(copied, ["ui.rkt", "commands.rkt", "keys.rkt"])
            self.assertEqual(
                sorted(os.listdir(edom)),
                ["commands.rkt", "demo.rkt", "init.rkt", "keys.rkt", "ui.rkt"],
            )
            with open(os.path.join(edom, "init.rkt")) as init:
                text = init.read()
            self.assertIn('(require "ui.rkt" "commands.rkt" "keys.rkt" "demo.rkt")', text)
            for name in ("private", "web.rkt", "packages"):
                self.assertNotIn(name, text)

    def test_without_the_owners_configuration_the_demo_has_its_own_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            edom = os.path.join(tmp, ".edom")
            copied = demo.copy_config(os.path.join(tmp, "none"), edom,
                                      os.path.join(demo.ROOT, "demo", "config"))
            self.assertEqual(copied, [])
            self.assertEqual(sorted(os.listdir(edom)), ["demo.rkt", "init.rkt"])

    def test_a_shot_has_the_demo_home_and_none_of_the_owners_variables(self):
        environ = {"PATH": "/bin", "HOME": "/Users/owner", "SSH_AUTH_SOCK": "/agent",
                   "EDOM_DIST": "/x", "XDG_CONFIG_HOME": "/Users/owner/.config",
                   "USER": "owner"}
        env = demo.shot_env("/tmp/demo/home", environ)
        self.assertEqual(env["HOME"], "/tmp/demo/home")
        # The Lisp is the checkout's, copied into the demo home: help names no path of
        # the owner's.
        self.assertEqual(env["EDOM_ROOT"], "/tmp/demo/home/.local/share/edom")
        for name in ("SSH_AUTH_SOCK", "EDOM_DIST", "XDG_CONFIG_HOME"):
            self.assertNotIn(name, env)
        self.assertNotIn("/Users/owner", " ".join(env.values()))

    def test_a_shot_is_scripted_ephemeral_and_watched(self):
        command = demo.shot_command("/w/invisible", "/b/edom", "/tmp/s.script",
                                    "/tmp/demo/home", "/tmp/demo")
        # The watch runs the app (R11).
        self.assertEqual(command[:2], ["/w/invisible", "/b/edom"])
        for flag in ("--script", "--no-activate", "--web-ephemeral", "--init-home",
                     "--init-cache", "--titlebar"):
            self.assertIn(flag, command)
        self.assertEqual(command[command.index("--init-home") + 1], "/tmp/demo/home")
        self.assertTrue(command[command.index("--init-cache") + 1].startswith("/tmp/demo/"))
        # No flag that names a file of the owner's or keeps state: no session, trust file,
        # web directory, history or packages.
        for flag in ("--session-file", "--trust-file", "--web-dir", "--history-file",
                     "--package-dir", "--ptyd-dir", "--instance-lock", "--blocker-dir"):
            self.assertNotIn(flag, command)

    def test_the_project_is_edoms_public_history(self):
        self.assertEqual(demo.clone_source("https://example.org/r"), ["https://example.org/r"])
        with tempfile.TemporaryDirectory() as tmp:
            # A directory with no `public` branch: the published repository instead.
            self.assertEqual(demo.clone_source(tmp), [demo.PUBLIC_URL])

    def test_the_videos(self):
        shot = demo.shot_video_args("/s/%06d.png", "/v/01.mp4", 30, 1920)
        self.assertEqual(shot[shot.index("-framerate") + 1], "30")
        vf = shot[shot.index("-vf") + 1]
        self.assertIn("format=yuv420p", vf)
        self.assertEqual(shot[shot.index("-c:v") + 1], "libx264")
        self.assertIn("+faststart", shot)
        gif = demo.gif_args("/o/demo.mp4", "/o/demo.gif", 10, 960)
        filters = gif[gif.index("-vf") + 1]
        self.assertIn("palettegen", filters)
        self.assertIn("paletteuse=dither", filters)

    def test_a_film_becomes_a_constant_rate_sequence_as_long_as_it_ran(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest = os.path.join(tmp, "frames.ffconcat")
            with open(manifest, "w") as out:
                out.write("ffconcat version 1.0\nfile 'a.png'\nduration 0.5\n"
                          "file 'b.png'\nduration 0.25\nfile 'b.png'\n")
            self.assertEqual(demo.read_manifest(manifest), [("a.png", 0.5), ("b.png", 0.25)])
            frames = demo.constant_rate(demo.read_manifest(manifest), 20)
            self.assertEqual(frames, ["a.png"] * 10 + ["b.png"] * 5)
            pattern = demo.sequence(manifest, os.path.join(tmp, "seq"), 20)
            self.assertEqual(len(os.listdir(os.path.dirname(pattern))), 15)
            self.assertEqual(os.readlink(pattern % 14), os.path.join(tmp, "b.png"))

    def test_shots_are_picked_by_name_or_topic(self):
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("git-1-status", "git-2-commit", "help-1-which-key", "gitk-1-x"):
                with open(os.path.join(tmp, name + ".script"), "w") as out:
                    out.write(f"# What {name} shows.\nquit\n")
            names = lambda picked: [os.path.basename(p) for p in demo.shots(picked, tmp)]
            self.assertEqual(len(names("")), 4)
            self.assertEqual(names("git"), ["git-1-status.script", "git-2-commit.script"])
            self.assertEqual(names("git-2,help"),
                             ["git-2-commit.script", "help-1-which-key.script"])
            self.assertEqual(demo.description(os.path.join(tmp, "git-1-status.script")),
                             "What git-1-status shows.")
            with self.assertRaises(SystemExit):
                demo.shots("nothing", tmp)

    def test_placeholders_are_filled(self):
        self.assertEqual(demo.fill("film {frames} {fps}", {"frames": "/f", "fps": "30"}),
                         "film /f 30")


if __name__ == "__main__":
    unittest.main()
