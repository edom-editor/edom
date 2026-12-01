//! The plain stores edom's builds kept before WV-0024, and moving their cookies into the
//! encrypted jar (WV-0027).
//!
//! WebKit's default persistent store keeps its cookies in CFNetwork's binary cookie format
//! (`~/Library/HTTPStorages/<id>.binarycookies`). It is read here, not through WebKit: making
//! WebKit's default store to read it would have WebKit write it again. Only the stores of
//! edom's own identities ([`LEGACY_IDS`]) are ever looked at.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::jar::{merge, now, Cookie, Jars, SameSite, Vault};

/// The identities edom's builds ran under with a persistent store: the bundle, the bare
/// binary, and the two example bundles.
pub const LEGACY_IDS: [&str; 4] = [
    "local.edom.app",
    "edom-shell",
    "local.edom.bare",
    "local.edom.plain",
];

/// The cookies of an old store go into this profile.
pub const LEGACY_PROFILE: &str = "default";

/// Seconds from 1970 to 2001, where CFAbsoluteTime starts.
const MAC_EPOCH: f64 = 978_307_200.0;
/// A cookie file larger than this is not read.
const LEGACY_LIMIT: u64 = 64 * 1024 * 1024;

/// What an identity's old store is made of, under `home`, in the order it is removed. The
/// first is the jar.
pub fn legacy_paths(home: &Path, id: &str) -> Vec<PathBuf> {
    let library = home.join("Library");
    vec![
        library
            .join("HTTPStorages")
            .join(format!("{id}.binarycookies")),
        library.join("HTTPStorages").join(id),
        library.join("WebKit").join(id).join("WebsiteData"),
        library.join("Caches").join(id).join("WebKit"),
    ]
}

/// The directories that hold an identity's old store, removed only if empty afterwards.
fn legacy_parents(home: &Path, id: &str) -> Vec<PathBuf> {
    let library = home.join("Library");
    vec![
        library.join("WebKit").join(id),
        library.join("Caches").join(id),
    ]
}

fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Whether any of edom's old stores is under `home`.
pub fn legacy_present(home: &Path) -> bool {
    LEGACY_IDS
        .iter()
        .any(|id| legacy_paths(home, id).iter().any(|path| exists(path)))
}

// ----- the binary cookie format ---------------------------------------------------------------

fn u32_be(bytes: &[u8], at: usize) -> Result<u32, String> {
    let b = bytes
        .get(at..at + 4)
        .ok_or_else(|| format!("cut short at byte {at}"))?;
    Ok(u32::from_be_bytes(b.try_into().expect("4 bytes")))
}

fn u32_le(bytes: &[u8], at: usize) -> Result<u32, String> {
    let b = bytes
        .get(at..at + 4)
        .ok_or_else(|| format!("cut short at byte {at}"))?;
    Ok(u32::from_le_bytes(b.try_into().expect("4 bytes")))
}

fn f64_le(bytes: &[u8], at: usize) -> Result<f64, String> {
    let b = bytes
        .get(at..at + 8)
        .ok_or_else(|| format!("cut short at byte {at}"))?;
    Ok(f64::from_le_bytes(b.try_into().expect("8 bytes")))
}

/// The NUL-terminated string at `at` of `record`.
fn c_string(record: &[u8], at: u32) -> Result<String, String> {
    let at = at as usize;
    let rest = record
        .get(at..)
        .ok_or_else(|| format!("a string at {at} is outside its cookie"))?;
    let end = rest
        .iter()
        .position(|b| *b == 0)
        .ok_or_else(|| format!("the string at {at} has no end"))?;
    String::from_utf8(rest[..end].to_vec()).map_err(|_| format!("the string at {at} is not UTF-8"))
}

fn mac_time(t: f64) -> Option<i64> {
    (t.is_finite() && t != 0.0).then(|| (t + MAC_EPOCH).round() as i64)
}

/// One cookie record of a page.
fn parse_cookie(record: &[u8]) -> Result<Cookie, String> {
    let flags = u32_le(record, 8)?;
    let domain = c_string(record, u32_le(record, 16)?)?;
    let name = c_string(record, u32_le(record, 20)?)?;
    let path = c_string(record, u32_le(record, 24)?)?;
    let value = c_string(record, u32_le(record, 28)?)?;
    let expires = mac_time(f64_le(record, 40)?);
    let created = mac_time(f64_le(record, 48)?);
    Ok(Cookie {
        name,
        value,
        domain,
        path,
        expires,
        created,
        secure: flags & 1 != 0,
        http_only: flags & 4 != 0,
        // The format's flags for SameSite are not documented; WebKit then applies none,
        // as for a cookie set without the attribute.
        same_site: SameSite::Unset,
    })
}

fn parse_page(page: &[u8]) -> Result<Vec<Cookie>, String> {
    if page.get(..4) != Some(&[0, 0, 1, 0][..]) {
        return Err("a page has no page header".to_owned());
    }
    let count = u32_le(page, 4)? as usize;
    if count > page.len() / 4 {
        return Err(format!("a page claims {count} cookies"));
    }
    let mut cookies = Vec::with_capacity(count);
    for i in 0..count {
        let offset = u32_le(page, 8 + 4 * i)? as usize;
        let size = u32_le(page, offset)? as usize;
        let record = page
            .get(
                offset
                    ..offset
                        .checked_add(size)
                        .ok_or("a cookie's size overflows")?,
            )
            .ok_or_else(|| format!("cookie {i} runs past its page"))?;
        if size < 56 {
            return Err(format!("cookie {i} is {size} bytes"));
        }
        cookies.push(parse_cookie(record)?);
    }
    Ok(cookies)
}

/// The cookies of a file in CFNetwork's binary cookie format.
pub fn parse_binary_cookies(bytes: &[u8]) -> Result<Vec<Cookie>, String> {
    if bytes.get(..4) != Some(&b"cook"[..]) {
        return Err("it does not start with \"cook\"".to_owned());
    }
    let pages = u32_be(bytes, 4)? as usize;
    if pages > bytes.len() / 4 {
        return Err(format!("it claims {pages} pages"));
    }
    let mut at = 8 + 4 * pages;
    let mut cookies = Vec::new();
    for i in 0..pages {
        let size = u32_be(bytes, 8 + 4 * i)? as usize;
        let page = bytes
            .get(at..at.checked_add(size).ok_or("a page's size overflows")?)
            .ok_or_else(|| format!("page {i} runs past the end"))?;
        cookies.extend(parse_page(page)?);
        at += size;
    }
    Ok(cookies)
}

// ----- moving --------------------------------------------------------------------------------

/// What [`migrate`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Migration {
    /// The cookies of the `default` profile now, the old stores' merged in.
    pub cookies: Vec<Cookie>,
    /// How many cookies the old jars held (expired ones included).
    pub found: usize,
    /// The old jars that were read.
    pub read: Vec<PathBuf>,
    /// What was removed, in order.
    pub removed: Vec<PathBuf>,
    /// What was left in place, and why.
    pub kept: Vec<(PathBuf, String)>,
}

fn remove_path(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        // A file, or a link, which is removed and not followed.
        fs::remove_file(path)
    }
}

/// Move the cookies of edom's old plain stores under `home` into the `default` profile's
/// jar, whose cookies are `current`, and then remove the old stores: each identity's only
/// if its jar was read (or it had none) and the new jar was written and read back with
/// every cookie. An identity whose jar does not parse is left as it is.
pub fn migrate(home: &Path, jars: &Jars, vault: &Vault, current: Vec<Cookie>) -> Migration {
    let mut migration = Migration::default();
    let mut imported = Vec::new();
    let mut movable = Vec::new();
    for id in LEGACY_IDS {
        let paths = legacy_paths(home, id);
        if !paths.iter().any(|path| exists(path)) {
            continue;
        }
        let jar = &paths[0];
        if exists(jar) {
            let read = fs::metadata(jar)
                .map_err(|error| error.to_string())
                .and_then(|meta| {
                    if meta.len() > LEGACY_LIMIT {
                        Err("it is larger than 64 MiB".to_owned())
                    } else {
                        fs::read(jar).map_err(|error| error.to_string())
                    }
                })
                .and_then(|bytes| parse_binary_cookies(&bytes));
            match read {
                Ok(cookies) => {
                    migration.found += cookies.len();
                    migration.read.push(jar.clone());
                    imported.extend(cookies);
                }
                Err(why) => {
                    migration.kept.push((jar.clone(), why));
                    continue;
                }
            }
        }
        movable.push(id);
    }
    let merged = merge(current.clone(), imported, now());
    let saved = jars.save(vault, LEGACY_PROFILE, &merged).and_then(|()| {
        let back = jars
            .load(vault, LEGACY_PROFILE)
            .map_err(|error| error.to_string())?;
        if back.cookies == merged {
            Ok(())
        } else {
            Err("the jar read back is not what was written".to_owned())
        }
    });
    if let Err(why) = saved {
        for id in movable {
            migration.kept.push((
                legacy_paths(home, id).remove(0),
                format!("not moved: {why}"),
            ));
        }
        migration.cookies = current;
        return migration;
    }
    migration.cookies = merged;
    for id in movable {
        for path in legacy_paths(home, id) {
            if !exists(&path) {
                continue;
            }
            match remove_path(&path) {
                Ok(()) => migration.removed.push(path),
                Err(error) => migration.kept.push((path, error.to_string())),
            }
        }
        for dir in legacy_parents(home, id) {
            // Only if empty: `remove_dir` refuses a directory with anything in it.
            if fs::remove_dir(&dir).is_ok() {
                migration.removed.push(dir);
            }
        }
    }
    // Once everything was moved, never again: a binarycookies file another program puts
    // at those paths later would log the owner in to its account (A-23, SEC-0056).
    if migration.kept.is_empty() {
        let _ = crate::jar::write_private(&migration_marker(jars), b"moved\n");
    }
    migration
}

/// The file in the jars' directory that says the old stores were moved in
/// ([`migrate`]); from then on [`migration_wanted`] says no.
fn migration_marker(jars: &Jars) -> PathBuf {
    jars.root.join(MIGRATED)
}

/// The name of [`migration_marker`].
pub const MIGRATED: &str = "legacy-moved";

/// Whether the old stores under `home` are to be moved into `jars`: there are some, no
/// earlier move finished, and the `default` jar was never saved by a build that counts its
/// saves (SEC-0065). The marker alone is a file another program can remove; the count is
/// kept with the key, so once edom has saved the jar, a binarycookies file put at the old
/// paths is never imported, marker or not.
pub fn migration_wanted(home: &Path, jars: &Jars, vault: &Vault) -> bool {
    vault.jar_generation(LEGACY_PROFILE) == 0
        && !exists(&migration_marker(jars))
        && legacy_present(home)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::jar::tests::{cookie, temp_dir};

    fn mac(t: Option<i64>) -> f64 {
        t.map_or(0.0, |t| t as f64 - MAC_EPOCH)
    }

    /// `cookies` in the binary cookie format, in pages of at most two.
    pub(crate) fn binary_cookies(cookies: &[Cookie]) -> Vec<u8> {
        let mut pages = Vec::new();
        for chunk in cookies.chunks(2) {
            let records: Vec<Vec<u8>> = chunk
                .iter()
                .map(|c| {
                    let mut strings = Vec::new();
                    let mut offsets = Vec::new();
                    for s in [&c.domain, &c.name, &c.path, &c.value] {
                        offsets.push(56 + strings.len() as u32);
                        strings.extend_from_slice(s.as_bytes());
                        strings.push(0);
                    }
                    let mut r = Vec::new();
                    r.extend_from_slice(&((56 + strings.len()) as u32).to_le_bytes());
                    r.extend_from_slice(&1u32.to_le_bytes());
                    let flags = u32::from(c.secure) | (u32::from(c.http_only) << 2);
                    r.extend_from_slice(&flags.to_le_bytes());
                    r.extend_from_slice(&0u32.to_le_bytes());
                    for o in offsets {
                        r.extend_from_slice(&o.to_le_bytes());
                    }
                    r.extend_from_slice(&[0; 8]);
                    r.extend_from_slice(&mac(c.expires).to_le_bytes());
                    r.extend_from_slice(&mac(c.created).to_le_bytes());
                    r.extend_from_slice(&strings);
                    r
                })
                .collect();
            let mut page = vec![0, 0, 1, 0];
            page.extend_from_slice(&(records.len() as u32).to_le_bytes());
            let mut offset = 8 + 4 * records.len() as u32 + 4;
            for r in &records {
                page.extend_from_slice(&offset.to_le_bytes());
                offset += r.len() as u32;
            }
            page.extend_from_slice(&[0; 4]);
            for r in records {
                page.extend_from_slice(&r);
            }
            pages.push(page);
        }
        let mut file = b"cook".to_vec();
        file.extend_from_slice(&(pages.len() as u32).to_be_bytes());
        for p in &pages {
            file.extend_from_slice(&(p.len() as u32).to_be_bytes());
        }
        for p in pages {
            file.extend_from_slice(&p);
        }
        // Checksum and footer, which are not read.
        file.extend_from_slice(&[0; 4]);
        file.extend_from_slice(&[0x07, 0x17, 0x20, 0x05, 0, 0, 0, 0x4b]);
        file
    }

    fn plain(mut c: Cookie) -> Cookie {
        // The format keeps no SameSite.
        c.same_site = SameSite::Unset;
        c
    }

    #[test]
    fn the_binary_format_is_read() {
        let mut a = plain(cookie(".example.com", "sid", "v1"));
        a.http_only = true;
        let mut b = plain(cookie("mail.example", "t", "v2"));
        b.secure = false;
        let mut c = plain(cookie("x.test", "session", "v3"));
        c.expires = None;
        let cookies = vec![a, b, c];
        assert_eq!(
            parse_binary_cookies(&binary_cookies(&cookies)).unwrap(),
            cookies
        );
        assert!(parse_binary_cookies(&binary_cookies(&[]))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_broken_file_is_an_error_not_a_panic() {
        let good = binary_cookies(&[plain(cookie("a.test", "n", "v"))]);
        assert!(parse_binary_cookies(b"nope").is_err());
        for len in 0..good.len() - 12 {
            // Everything but the unread checksum and footer matters.
            assert!(parse_binary_cookies(&good[..len]).is_err(), "{len}");
        }
        let mut huge = good.clone();
        huge[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(parse_binary_cookies(&huge).is_err());
        let mut far = good.clone();
        // The first cookie's offset in its page, pointed far away.
        let page = 12;
        far[page + 8..page + 12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_binary_cookies(&far).is_err());
    }

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn the_old_stores_move_into_the_default_jar_and_are_removed() {
        let home = temp_dir("migrate");
        let lib = home.join("Library");
        let app = plain(cookie(".bank.example", "sid", "from-app"));
        let mut shell = plain(cookie("mail.example", "m", "from-shell"));
        shell.created = Some(shell.created.unwrap() - 10);
        let mut expired = plain(cookie("old.example", "o", "gone"));
        expired.expires = Some(now() - 100);
        write(
            &lib.join("HTTPStorages/local.edom.app.binarycookies"),
            &binary_cookies(&[app.clone(), expired]),
        );
        write(
            &lib.join("HTTPStorages/edom-shell.binarycookies"),
            &binary_cookies(&[shell.clone()]),
        );
        write(
            &lib.join("WebKit/local.edom.app/WebsiteData/LocalStorage/x"),
            b"ls",
        );
        write(
            &lib.join("Caches/local.edom.app/WebKit/NetworkCache/y"),
            b"c",
        );
        // Something else in the identity's cache directory stays, and so does it.
        write(&lib.join("Caches/local.edom.app/other"), b"keep");
        // Data only, no jar: removed too.
        write(
            &lib.join("WebKit/local.edom.plain/WebsiteData/IndexedDB/z"),
            b"i",
        );
        // Another application's store and Safari's are not touched.
        write(
            &lib.join("HTTPStorages/com.apple.Safari.binarycookies"),
            b"safari",
        );
        write(
            &lib.join("HTTPStorages/org.example.other.binarycookies"),
            b"other",
        );
        write(&lib.join("WebKit/org.example.other/WebsiteData/a"), b"o");
        assert!(legacy_present(&home));

        let jars = Jars::new(home.join("web"));
        let vault = crate::jar::tests::vault();
        // A cookie the new jar has already wins over an older one of the old jar.
        let mut current = plain(cookie("mail.example", "m", "current"));
        current.created = Some(now());
        let migration = migrate(&home, &jars, &vault, vec![current.clone()]);
        assert_eq!(migration.found, 3);
        assert_eq!(migration.kept, vec![]);
        assert_eq!(migration.cookies, vec![current, app]);
        assert_eq!(
            jars.load(&vault, LEGACY_PROFILE).unwrap().cookies,
            migration.cookies
        );
        let removed: Vec<String> = migration
            .removed
            .iter()
            .map(|p| p.strip_prefix(&lib).unwrap().display().to_string())
            .collect();
        assert_eq!(
            removed,
            [
                "HTTPStorages/local.edom.app.binarycookies",
                "WebKit/local.edom.app/WebsiteData",
                "Caches/local.edom.app/WebKit",
                "WebKit/local.edom.app",
                "HTTPStorages/edom-shell.binarycookies",
                "WebKit/local.edom.plain/WebsiteData",
                "WebKit/local.edom.plain",
            ]
        );
        assert!(lib.join("Caches/local.edom.app/other").exists());
        assert!(lib
            .join("HTTPStorages/com.apple.Safari.binarycookies")
            .exists());
        assert!(lib
            .join("HTTPStorages/org.example.other.binarycookies")
            .exists());
        assert!(lib.join("WebKit/org.example.other/WebsiteData/a").exists());
        assert!(!legacy_present(&home));
        // A store planted later is not imported: the move was done once (A-23).
        write(
            &lib.join("HTTPStorages/edom-shell.binarycookies"),
            &binary_cookies(&[plain(cookie("bank.example", "sid", "attacker"))]),
        );
        assert!(legacy_present(&home));
        assert!(!migration_wanted(&home, &jars, &vault));
        // Nor when the marker is removed as well: the default jar was saved (SEC-0065).
        fs::remove_file(jars.root.join(MIGRATED)).unwrap();
        assert!(vault.jar_generation(LEGACY_PROFILE) > 0);
        assert!(!migration_wanted(&home, &jars, &vault));
        assert!(migration_wanted(&home, &jars, &crate::jar::tests::vault()));
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_store_that_does_not_parse_is_left_alone() {
        let home = temp_dir("migrate-bad");
        let lib = home.join("Library");
        write(
            &lib.join("HTTPStorages/local.edom.app.binarycookies"),
            b"cook\0\0\0\x09",
        );
        write(&lib.join("WebKit/local.edom.app/WebsiteData/x"), b"ls");
        let good = plain(cookie("a.example", "n", "v"));
        write(
            &lib.join("HTTPStorages/local.edom.bare.binarycookies"),
            &binary_cookies(std::slice::from_ref(&good)),
        );
        let jars = Jars::new(home.join("web"));
        let vault = crate::jar::tests::vault();
        let migration = migrate(&home, &jars, &vault, Vec::new());
        assert_eq!(migration.cookies, vec![good]);
        assert_eq!(migration.kept.len(), 1);
        assert!(lib
            .join("HTTPStorages/local.edom.app.binarycookies")
            .exists());
        assert!(lib.join("WebKit/local.edom.app/WebsiteData/x").exists());
        assert!(!lib
            .join("HTTPStorages/local.edom.bare.binarycookies")
            .exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn nothing_is_removed_when_the_jar_cannot_be_written() {
        let home = temp_dir("migrate-nowrite");
        let lib = home.join("Library");
        write(
            &lib.join("HTTPStorages/edom-shell.binarycookies"),
            &binary_cookies(&[plain(cookie("a.example", "n", "v"))]),
        );
        // The web directory is a file, so no jar can be written under it.
        write(&home.join("web"), b"not a directory");
        let jars = Jars::new(home.join("web"));
        let vault = crate::jar::tests::vault();
        let migration = migrate(&home, &jars, &vault, Vec::new());
        assert!(migration.removed.is_empty());
        assert_eq!(migration.kept.len(), 1);
        assert!(migration.cookies.is_empty());
        assert!(lib.join("HTTPStorages/edom-shell.binarycookies").exists());
        fs::remove_dir_all(home).unwrap();
    }
}
