//! The key tables of the guides (`docs/guide/*.md`) and of the key reference
//! (`docs/reference/keys.md`), checked against a fresh edom with no init file: every row of a
//! table headed `| Key | Where | Command |` must run that command there, and the reference's
//! table of Emacs's keys has every key of the global layer. `Where` is a place of `docs/notes/owner-keys.md` (`global` is evil off; `normal`, `leader`,
//! `visual`, `insert` are evil's states; `minibuffer` is `M-x` open).

use crate::keys_md;

use edom_core::KeySeq;

fn code(cell: &str) -> Option<String> {
    let inner = cell.strip_prefix('`')?.strip_suffix('`')?;
    (!inner.contains('`')).then(|| inner.to_owned())
}

struct Row {
    file: String,
    key: String,
    place: String,
    command: String,
}

fn rows() -> Vec<Row> {
    let dir = edom_test_support::repo_root!().join("docs/guide");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("docs/guide exists")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    files.sort();
    files.push(dir.join("../reference/keys.md"));
    let mut rows = Vec::new();
    for path in files {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        let mut in_table = false;
        for line in text.lines() {
            if !line.starts_with('|') {
                in_table = false;
                continue;
            }
            let cells: Vec<&str> = line.trim_matches('|').split(" | ").map(str::trim).collect();
            if cells.len() >= 3 && cells[0] == "Key" && cells[1] == "Where" && cells[2] == "Command"
            {
                in_table = true;
                continue;
            }
            if !in_table || cells.len() < 3 {
                continue;
            }
            let (Some(key), Some(place), Some(command)) =
                (code(cells[0]), code(cells[1]), code(cells[2]))
            else {
                continue;
            };
            rows.push(Row {
                file: file.clone(),
                key,
                place,
                command,
            });
        }
    }
    rows
}

/// Every key the global layer of a fresh edom binds to a command is a row of
/// docs/reference/keys.md's table of Emacs's keys, with that command.
// spec: packages/magit#R17
#[test]
fn the_key_reference_lists_every_global_key() {
    let ed = keys_md::context_in(edom_dist::editor(), "global");
    let listed: Vec<(String, String)> = rows()
        .into_iter()
        .filter(|row| row.file == "keys.md" && row.place == "global")
        .map(|row| (row.key, row.command))
        .collect();
    let missing: Vec<String> = ed
        .layer_bindings(edom_core::GLOBAL_LAYER)
        .unwrap()
        .into_iter()
        .map(|(key, command)| (key.to_string(), command))
        .filter(|row| !listed.contains(row))
        .map(|(key, command)| format!("{key} {command}"))
        .collect();
    assert!(
        missing.is_empty(),
        "not in docs/reference/keys.md:\n{}",
        missing.join("\n")
    );
}

/// docs/guide/03-from-emacs.md says these Emacs keys do nothing with evil off. When one of
/// them gets a command, change the guide and this list.
#[test]
fn the_emacs_keys_the_guide_calls_missing_are_unbound() {
    let ed = keys_md::context_in(edom_dist::editor(), "global");
    for key in ["M-h", "M-k", "C-x C-t", "M-^"] {
        let seq: KeySeq = key.parse().unwrap();
        let got = ed.describe_key(&seq).map(|d| d.command);
        assert_eq!(got, None, "{key} is bound now: docs/guide/03-from-emacs.md");
    }
}
